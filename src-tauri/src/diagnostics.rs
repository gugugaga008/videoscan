//! M8 diagnostics only: no updater/scheduler policy, IPC registration or global logger.
//! All persisted and exported user text passes through a fresh, store-backed redactor.
use crate::{ffmpeg_installer, models::AppSettings, store::AppStore};
use anyhow::{anyhow, bail, ensure, Context, Result};
use chrono::{DateTime, Days, Local, NaiveDate, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

pub const REDACTED: &str = "***REDACTED***";
pub const MAX_LOG_BYTES: u64 = 20 * 1024 * 1024;
pub const LOG_RETENTION_DAYS: u64 = 14;
pub const MAX_ERROR_ROWS: usize = 2000;
const MAX_REDACTION_DEPTH: usize = 32;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ErrorContext {
    pub module: String,
    /// Logging level; severity (when set) takes precedence for the SQLite record.
    pub level: String,
    pub severity: String,
    pub stage: String,
    pub message: String,
    pub video_id: Option<String>,
    pub video_name: Option<String>,
    pub task_id: Option<String>,
    pub provider_name: Option<String>,
    pub model_name: Option<String>,
    pub http_status: Option<u16>,
    pub summary: String,
    /// Caller-supplied errors must use format!("{error:#}"), not error.to_string().
    pub raw_error: String,
    /// Structured metadata is preferred; context_json remains accepted for frontend IPC.
    pub context: Value,
    pub context_json: String,
}
impl ErrorContext {
    pub fn new(module: impl Into<String>, raw_error: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            raw_error: raw_error.into(),
            level: "error".into(),
            context_json: "{}".into(),
            ..Default::default()
        }
    }
    /// Retains every anyhow context/cause (including stderr and metadata failures).
    pub fn from_error(module: impl Into<String>, error: &anyhow::Error) -> Self {
        Self::new(module, format!("{error:#}"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorLogItem {
    pub id: String,
    pub occurred_at: String,
    pub category: String,
    pub severity: String,
    pub stage: String,
    pub video_id: Option<String>,
    pub video_name: Option<String>,
    pub task_id: Option<String>,
    pub provider_name: Option<String>,
    pub model_name: Option<String>,
    pub http_status: Option<u16>,
    pub summary: String,
    pub raw_error: String,
    pub suggested_fix: String,
    pub action_target: String,
    #[serde(default = "empty_context")]
    pub context_json: String,
}
fn empty_context() -> String {
    "{}".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorCategoryStat {
    pub category: String,
    pub label: String,
    pub count: usize,
    pub latest_at: String,
    pub top_suggestion: String,
    pub action_target: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorAnalysisReport {
    pub total_errors: usize,
    pub window_days: u32,
    pub health_level: String,
    pub headline: String,
    pub categories: Vec<ErrorCategoryStat>,
    pub recent_errors: Vec<ErrorLogItem>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorClassification {
    pub category: String,
    pub summary: String,
    pub suggested_fix: String,
    pub action_target: String,
    pub http_status: Option<u16>,
}

/// Pattern-only redaction for callers that do not have an AppStore. Diagnostics adds
/// ALL configured header values and keys on each operation, including disabled providers.
pub fn sanitize_secrets(input: &str) -> String {
    SecretRedactor::default().text(input, 0)
}
/// Request-scoped redaction also covers unsaved provider drafts and credentials
/// replaced while an HTTP request was in flight. Keep causes, mask only their values.
pub fn sanitize_with_values(input: &str, values: &[String]) -> String {
    let mut redactor = SecretRedactor::default();
    for value in values {
        redactor.add(value);
    }
    redactor.text(input, 0)
}

#[derive(Default)]
pub struct SecretRedactor {
    secrets: BTreeSet<String>,
    /// Provider display names that must stay readable even when a short credential
    /// (or an unfortunate apiKey like "magpie") collides with the provider name.
    protected_names: BTreeSet<String>,
}
impl SecretRedactor {
    /// Register a display name that global substring replacement must never touch.
    pub fn protect_display_name(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.protected_names.insert(name.to_owned());
            self.protected_names.insert(name.to_ascii_lowercase());
        }
    }
}
fn normalized_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn is_secret_key(key: &str) -> bool {
    let key = normalized_key(key);
    matches!(
        key.as_str(),
        "apikey"
            | "authorization"
            | "proxyauthorization"
            | "xapikey"
            | "token"
            | "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "password"
            | "passwd"
            | "userpass"
            | "secret"
            | "clientsecret"
            | "credential"
            | "credentials"
            | "cookie"
            | "setcookie"
            | "signature"
            | "sig"
            | "xauthtoken"
            | "sessiontoken"
    ) || key.ends_with("apikey")
        || key.ends_with("password")
        || key.ends_with("accesstoken")
}
fn is_headers_key(key: &str) -> bool {
    matches!(
        normalized_key(key).as_str(),
        "headers" | "customheaders" | "requestheaders" | "responseheaders" | "headersjson"
    )
}
impl SecretRedactor {
    pub(crate) fn add(&mut self, secret: &str) {
        if secret.is_empty() || secret == REDACTED {
            return;
        }
        // A credential field that collides with a protected display name is masked
        // at the field level (is_secret_key / headers handling) but must not enter
        // the global substring set, or the provider's own name becomes unreadable.
        if self.protected_names.contains(secret)
            || self
                .protected_names
                .contains(&secret.to_ascii_lowercase())
        {
            return;
        }
        // Very short values are too risky as global substrings (they redact
        // unrelated words); field-level masking still covers them.
        if secret.chars().count() < 6 {
            return;
        }
        self.secrets.insert(secret.to_owned());
        if !secret.trim().is_empty() && secret.trim() != secret {
            self.add(secret.trim());
        }
        // Values may be quoted repeatedly inside SDK errors or URL-encoded by an HTTP client.
        let mut escaped = secret.to_owned();
        for _ in 0..8 {
            let quoted = serde_json::to_string(&escaped).expect("string serialization");
            let next = quoted[1..quoted.len() - 1].to_owned();
            if next == escaped {
                break;
            }
            self.secrets.insert(next.clone());
            escaped = next;
        }
        self.secrets.insert(percent_encode(secret));
        self.secrets
            .insert(percent_encode(secret).to_ascii_lowercase());
        for scheme in ["Bearer ", "Basic ", "Token "] {
            if let Some(value) = strip_prefix_ascii_case(secret, scheme) {
                if !value.trim().is_empty() {
                    self.secrets.insert(value.trim().to_owned());
                }
            }
        }
    }
    fn collect(&mut self, value: &Value, headers: bool) {
        match value {
            Value::Object(map) => {
                // Display names are registered FIRST: a later apiKey equal to a
                // provider name must never redact that name everywhere.
                for (key, value) in map {
                    if matches!(normalized_key(key).as_str(), "name" | "providername") {
                        if let Value::String(text) = value {
                            self.protect_display_name(text);
                        }
                    }
                }
                for (key, value) in map {
                    if headers || is_secret_key(key) {
                        self.collect_strings(value);
                    } else {
                        self.collect(value, is_headers_key(key));
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.collect(item, headers);
                }
            }
            Value::String(text) => {
                if headers {
                    self.add(text);
                }
                self.collect_url_credentials(text);
                if let Ok(nested) = serde_json::from_str::<Value>(text) {
                    if !nested.is_string() {
                        self.collect(&nested, headers);
                    }
                }
            }
            _ => {}
        }
    }
    fn collect_strings(&mut self, value: &Value) {
        match value {
            Value::String(text) => {
                self.add(text);
                self.collect_url_credentials(text);
                // SDKs may decode a configured opaque JSON header before echoing it.
                // Keep both the literal value and its decoded leaves masked globally.
                if let Ok(nested) = serde_json::from_str::<Value>(text) {
                    self.collect_strings(&nested);
                }
            }
            Value::Array(items) => items.iter().for_each(|v| self.collect_strings(v)),
            Value::Object(map) => map.values().for_each(|v| self.collect_strings(v)),
            Value::Number(number) => self.add(&number.to_string()),
            _ => {}
        }
    }
    fn collect_url_credentials(&mut self, text: &str) {
        for (_, _, url) in urls_in(text) {
            if !url.username().is_empty() {
                self.add(url.username());
                self.add(&percent_decode(url.username()));
            }
            if let Some(password) = url.password() {
                self.add(password);
                self.add(&percent_decode(password));
            }
            for (key, value) in url.query_pairs() {
                self.add(if value.is_empty() { &key } else { &value });
            }
            if let Some(fragment) = url.fragment() {
                self.add(fragment);
            }
        }
    }
    fn known(&self, input: &str) -> String {
        let mut secrets: Vec<_> = self.secrets.iter().filter(|s| !s.is_empty()).collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let protected: Vec<_> = input
            .match_indices(REDACTED)
            .map(|(i, _)| (i, i + REDACTED.len()))
            .collect();
        let mut ranges = Vec::new();
        for secret in secrets {
            for (start, _) in input.match_indices(secret.as_str()) {
                let end = start + secret.len();
                // Preserve an existing marker, but still mask a configured value that
                // contains/crosses a marker (splitting on the marker would miss it).
                if !protected.iter().any(|(a, b)| start >= *a && end <= *b) {
                    ranges.push((start, end));
                }
            }
        }
        ranges.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            merged.push((start, end));
        }
        let mut out = String::new();
        let mut copied = 0;
        for (start, end) in merged {
            out.push_str(&input[copied..start]);
            out.push_str(REDACTED);
            copied = end;
        }
        out.push_str(&input[copied..]);
        out
    }
    fn fragment(&self, input: &str) -> String {
        // A key added AFTER a long log was written could straddle two fragments.
        // Redact matching boundary pieces as well as complete values at export.
        let mut start = 0;
        let mut end = input.len();
        for secret in &self.secrets {
            // Fail closed for unusually large opaque headers, without quadratic scans.
            if secret.len() > 4096 {
                return REDACTED.into();
            }
            for (split, _) in secret.char_indices().skip(1) {
                let prefix = &secret[..split];
                let suffix = &secret[split..];
                if input.ends_with(prefix) {
                    end = end.min(input.len() - prefix.len());
                }
                if input.starts_with(suffix) {
                    start = start.max(suffix.len());
                }
            }
        }
        if start >= end {
            return REDACTED.into();
        }
        let mut out = String::new();
        if start > 0 {
            out.push_str(REDACTED);
        }
        out.push_str(&input[start..end]);
        if end < input.len() {
            out.push_str(REDACTED);
        }
        self.text(&out, 0)
    }
    fn value(&self, value: Value, depth: usize, headers: bool) -> Value {
        if depth > MAX_REDACTION_DEPTH {
            return Value::String(REDACTED.into());
        }
        match value {
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, value)| {
                        let redacted = if headers || is_secret_key(&key) {
                            Value::String(REDACTED.into())
                        } else {
                            self.value(value, depth + 1, is_headers_key(&key))
                        };
                        (self.text(&key, depth + 1), redacted)
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|v| self.value(v, depth + 1, headers))
                    .collect(),
            ),
            Value::String(text) if headers => {
                let _ = text;
                Value::String(REDACTED.into())
            }
            Value::String(text) => Value::String(self.text(&text, depth + 1)),
            other if headers => {
                let _ = other;
                Value::String(REDACTED.into())
            }
            other => other,
        }
    }
    pub(crate) fn text(&self, input: &str, depth: usize) -> String {
        if depth > MAX_REDACTION_DEPTH {
            return REDACTED.into();
        }
        // Mask actual configured values BEFORE generic token/JSON rewrites can split
        // them (e.g. an arbitrary header containing quotes, slashes or a JSON object).
        let known = self.known(input);
        if known != input {
            let was_json = serde_json::from_str::<Value>(input).is_ok();
            let clean = self.text(&known, depth + 1);
            if was_json && serde_json::from_str::<Value>(&clean).is_err() {
                // Keep context_json valid even if a secret straddled JSON punctuation.
                return serde_json::to_string(&clean).expect("string serialization");
            }
            return clean;
        }
        if let Ok(value) = serde_json::from_str::<Value>(input) {
            if !value.is_number() && !value.is_boolean() && !value.is_null() {
                return serde_json::to_string(&self.value(value, depth + 1, false))
                    .expect("JSON value serialization");
            }
        }
        let mut text = redact_embedded_json(self, input, depth + 1);
        // SDK errors sometimes contain escaped JSON without an enclosing JSON string.
        // Inspect its decoded representation too, rather than relying on a quote regex.
        if text.contains("\\\"") || text.contains("\\u") {
            let decoded = decode_json_escapes(&text);
            if decoded != text {
                let clean = self.text(&decoded, depth + 1);
                if clean != decoded {
                    text = clean;
                }
            }
        }
        // Parse URLs before assignment masking inserts quotes into ?token= values.
        text = redact_urls(&text);
        text = redact_assignments(&text);
        text = redact_bearer_and_keys(&text);
        self.known(&text)
    }
    fn typed<T: Serialize + DeserializeOwned>(&self, item: &T) -> Result<T> {
        let value = self.value(serde_json::to_value(item)?, 0, false);
        Ok(serde_json::from_value(value)?)
    }
    fn json(&self, value: Value) -> Result<String> {
        let value = self.value(value, 0, false);
        // A second pattern pass at the final serialization boundary also covers legacy JSONL.
        Ok(sanitize_secrets(&serde_json::to_string_pretty(&value)?))
    }
}

fn strip_prefix_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|s| s.eq_ignore_ascii_case(prefix))
        .and_then(|_| text.get(prefix.len()..))
}
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            if let Ok(value) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn urls_in(text: &str) -> Vec<(usize, usize, reqwest::Url)> {
    let bytes = text.as_bytes();
    let mut urls = Vec::new();
    for (colon, _) in text.match_indices("://") {
        let mut start = colon;
        while start > 0
            && (bytes[start - 1].is_ascii_alphanumeric()
                || matches!(bytes[start - 1], b'+' | b'-' | b'.'))
        {
            start -= 1;
        }
        if start == colon || !bytes[start].is_ascii_alphabetic() {
            continue;
        }
        let mut end = colon + 3;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && !matches!(
                bytes[end],
                b'"' | b'\'' | b'<' | b'>' | b'\\' | b'`' | b'{' | b'}'
            )
        {
            end += 1;
        }
        while end > colon + 3 && matches!(bytes[end - 1], b',' | b';' | b')' | b'.') {
            end -= 1;
        }
        if let Ok(url) = reqwest::Url::parse(&text[start..end]) {
            urls.push((start, end, url));
        }
    }
    urls
}
fn redact_urls(text: &str) -> String {
    let mut out = String::new();
    let mut copied = 0;
    for (start, end, mut url) in urls_in(text) {
        if start < copied {
            continue;
        }
        let credentials = !url.username().is_empty() || url.password().is_some();
        let query = url.query().is_some();
        let fragment = url.fragment().is_some();
        if !credentials && !query && !fragment {
            continue;
        }
        if credentials {
            let _ = url.set_username(REDACTED);
            let _ = url.set_password(Some(REDACTED));
        }
        if query {
            let pairs: Vec<_> = url
                .query_pairs()
                .map(|(key, value)| {
                    if value.is_empty() {
                        REDACTED.into()
                    } else {
                        key.into_owned()
                    }
                })
                .collect();
            url.query_pairs_mut()
                .clear()
                .extend_pairs(pairs.iter().map(|k| (k.as_str(), REDACTED)));
        }
        if fragment {
            url.set_fragment(Some(REDACTED));
        }
        out.push_str(&text[copied..start]);
        out.push_str(url.as_str());
        copied = end;
    }
    out.push_str(&text[copied..]);
    out
}
fn first_json(text: &str) -> Option<(Value, usize)> {
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let value = values.next()?.ok()?;
    Some((value, values.byte_offset()))
}
fn redact_embedded_json(redactor: &SecretRedactor, text: &str, depth: usize) -> String {
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < text.len() {
        let byte = text.as_bytes()[i];
        if matches!(byte, b'{' | b'[' | b'"') {
            if let Some((value, length)) = first_json(&text[i..]) {
                out.push_str(&text[copied..i]);
                out.push_str(
                    &serde_json::to_string(&redactor.value(value, depth + 1, false))
                        .expect("JSON value serialization"),
                );
                i += length;
                copied = i;
                continue;
            }
        }
        i += text[i..].chars().next().expect("character").len_utf8();
    }
    out.push_str(&text[copied..]);
    out
}
fn decode_json_escapes(text: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        if text.as_bytes()[i] == b'\\' && i + 1 < text.len() {
            let next = text.as_bytes()[i + 1];
            let decoded = match next {
                b'"' => Some('"'),
                b'\\' => Some('\\'),
                b'/' => Some('/'),
                b'n' => Some('\n'),
                b'r' => Some('\r'),
                b't' => Some('\t'),
                b'b' => Some('\u{0008}'),
                b'f' => Some('\u{000c}'),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                i += 2;
                continue;
            }
            if next == b'u' {
                let remaining = &text[i..];
                let original_i = i;
                for length in [12, 6] {
                    if let Some(sequence) = remaining.get(..length) {
                        if let Ok(decoded) =
                            serde_json::from_str::<String>(&format!("\"{sequence}\""))
                        {
                            out.push_str(&decoded);
                            i += length;
                            break;
                        }
                    }
                }
                if i != original_i {
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().expect("character");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
fn assignment_value_end(text: &str, start: usize, authorization: bool) -> usize {
    let bytes = text.as_bytes();
    if start == bytes.len() {
        return start;
    }
    if matches!(bytes[start], b'"' | b'{' | b'[') {
        if let Some((_, length)) = first_json(&text[start..]) {
            return start + length;
        }
    }
    if matches!(bytes[start], b'"' | b'\'') {
        let quote = bytes[start];
        let mut i = start + 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == quote {
                return i + 1;
            }
            i += 1;
        }
        return bytes.len();
    }
    if matches!(bytes[start], b'{' | b'[') {
        // A malformed dumped header map is still sensitive. Fail closed for that value.
        let close = if bytes[start] == b'{' { b'}' } else { b']' };
        return bytes[start..]
            .iter()
            .position(|b| *b == close)
            .map(|n| start + n + 1)
            .unwrap_or(bytes.len());
    }
    if authorization {
        // Authorization is opaque, not necessarily Bearer/Basic. Digest, custom
        // schemes and credentials containing spaces/commas must also be removed.
        let mut end = start;
        while end < bytes.len() && !matches!(bytes[end], b'\r' | b'\n' | b'"' | b'\'' | b'}' | b']')
        {
            end += 1;
        }
        return end;
    }
    let mut end = start;
    while end < bytes.len()
        && !bytes[end].is_ascii_whitespace()
        && !matches!(bytes[end], b',' | b';' | b'&' | b'}' | b']' | b'"' | b'\'')
    {
        end += 1;
    }
    end
}
fn redact_assignments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphabetic()
            || (i > 0
                && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'-')))
        {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-'))
        {
            i += 1;
        }
        let key = &text[start..i];
        if !is_secret_key(key) && !is_headers_key(key) {
            continue;
        }
        let mut separator = i;
        while separator < bytes.len()
            && (bytes[separator].is_ascii_whitespace()
                || matches!(bytes[separator], b'"' | b'\'' | b'\\'))
        {
            separator += 1;
        }
        if separator == bytes.len() || !matches!(bytes[separator], b':' | b'=') {
            continue;
        }
        let mut value = separator + 1;
        while value < bytes.len() && bytes[value].is_ascii_whitespace() {
            value += 1;
        }
        let end = assignment_value_end(text, value, normalized_key(key).ends_with("authorization"));
        if end == value {
            continue;
        }
        out.push_str(&text[copied..value]);
        out.push('"');
        out.push_str(REDACTED);
        out.push('"');
        copied = end;
        i = end;
    }
    out.push_str(&text[copied..]);
    out
}
fn redact_bearer_and_keys(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if boundary
            && strip_prefix_ascii_case(&text[i..], "bearer").is_some()
            && bytes.get(i + 6).is_some_and(u8::is_ascii_whitespace)
        {
            let mut start = i + 6;
            while start < bytes.len() && bytes[start].is_ascii_whitespace() {
                start += 1;
            }
            let mut end = start;
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(
                    bytes[end],
                    b'"' | b'\'' | b'\\' | b',' | b';' | b'}' | b']' | b'&'
                )
            {
                end += 1;
            }
            if end > start {
                out.push_str(&text[copied..start]);
                out.push_str(REDACTED);
                copied = end;
                i = end;
                continue;
            }
        }
        if boundary && text[i..].starts_with("sk-") {
            let mut end = i + 3;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
            {
                end += 1;
            }
            if end > i + 3 {
                out.push_str(&text[copied..i + 3]);
                out.push_str(REDACTED);
                copied = end;
                i = end;
                continue;
            }
        }
        // i must remain a UTF-8 boundary when looking for ASCII markers.
        i += text[i..].chars().next().expect("character").len_utf8();
    }
    out.push_str(&text[copied..]);
    out
}

fn inferred_http_status(raw: &str) -> Option<u16> {
    let bytes = raw.as_bytes();
    let mut fallback = None;
    for (i, chunk) in bytes.windows(3).enumerate() {
        if !chunk.iter().all(u8::is_ascii_digit)
            || (i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.'))
            || bytes
                .get(i + 3)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'.')
        {
            continue;
        }
        let code = ((chunk[0] - b'0') as u16) * 100
            + ((chunk[1] - b'0') as u16) * 10
            + (chunk[2] - b'0') as u16;
        if !(400..600).contains(&code) {
            continue;
        }
        let mut start = i.saturating_sub(40);
        while !raw.is_char_boundary(start) {
            start += 1;
        }
        let prefix = raw[start..i].to_ascii_lowercase();
        if prefix.contains("http") || prefix.contains("status") || prefix.contains("状态码") {
            return Some(code);
        }
        // A bare 401/429 remains supported, but never beats an explicit HTTP/status code.
        if fallback.is_none() {
            fallback = Some(code);
        }
    }
    fallback
}
fn category_rule(category: &str) -> (&'static str, &'static str, &'static str) {
    match category {
        "vlm_auth" => ("API 密钥无效或无权限", "检查供应商 API Key 是否正确、余额是否充足，并在供应商管理中重新「测试连接」。", "settings:providers"),
        "vlm_rate_limit" => ("模型接口触发限流 (429)", "建议降低「视觉模型并发数」至 1–2，或使用「定时分析」在夜间闲置窗口错峰运行。", "settings:concurrency"),
        "vlm_timeout" => ("模型请求超时", "适当增大供应商超时时间（建议 180s+），或减小「单次总览最多大图数」降低请求负载。", "settings:providers"),
        "vlm_bad_response" => ("模型返回格式异常或为空", "确认所选模型具备 Vision 能力；检查返回内容与接口兼容性，或恢复默认提示词。", "settings:routing"),
        "vlm_http" => ("模型名称或接口路径无效", "核对供应商 Base URL 是否包含 /v1，并点击「拉取模型」重新选择有效模型 ID；若为 5xx 请检查供应商服务状态后重试。", "settings:routing"),
        "network" => ("网络连接或代理异常", "检查网络连通性、DNS、TLS 与系统代理设置；若使用本地 Ollama，请确认服务已经启动。", "settings:providers"),
        "ffmpeg" => ("FFmpeg 处理失败或组件缺失", "请前往「组件与国内源」重新检测或一键安装 FFmpeg；确认原视频未被移动、损坏且组件可执行。", "settings:deps"),
        "codec" => ("视频编码不被内置引擎直接支持", "常见于 DJI H.265 / HEVC 10-bit 素材，请在播放器中点击「生成 720p 兼容预览流」。", ""),
        "storage" => ("存储目录读写或空间异常", "检查数据存储目录剩余磁盘空间、读写权限及文件占用；不要手工替换正在使用的 SQLite 数据库。", "settings:storage"),
        "queue" => ("任务队列执行异常", "查看完整错误链与失败阶段；修复原因后重试任务。若为定时任务，请检查时间窗、预算与连续失败限制。", ""),
        "frontend" => ("界面运行异常", "复制完整错误详情，重新加载当前页面；若反复出现，请导出脱敏运行诊断报告以便排查。", ""),
        _ => ("运行过程中发生未知异常", "查看完整错误链和发生阶段，检查组件、供应商及存储配置；仍无法解决时请导出脱敏诊断报告。", ""),
    }
}
pub fn classify_error(raw_error: &str) -> ErrorClassification {
    classify_with_context(raw_error, "", "", None)
}
fn classify_with_context(
    raw: &str,
    module: &str,
    stage: &str,
    status: Option<u16>,
) -> ErrorClassification {
    let lower = raw.to_lowercase();
    let has = |patterns: &[&str]| patterns.iter().any(|p| lower.contains(p));
    let status = status.or_else(|| inferred_http_status(raw));
    let category = if module.eq_ignore_ascii_case("frontend") || stage == "ui" {
        "frontend"
    } else if matches!(status, Some(401 | 403)) {
        "vlm_auth"
    } else if status == Some(429) {
        "vlm_rate_limit"
    } else if status == Some(404) {
        "vlm_http"
    } else if matches!(status, Some(408 | 504)) {
        "vlm_timeout"
    } else if has(&[
        "invalidapikey",
        "invalid_api_key",
        "api key",
        "api_key",
        "apikey",
        "密钥无效",
        "鉴权失败",
    ]) {
        "vlm_auth"
    } else if has(&["ratelimit", "rate_limit", "too many requests", "限流"]) {
        "vlm_rate_limit"
    } else if has(&["model_not_found", "model not found", "不存在"]) {
        "vlm_http"
    } else if has(&["timed out", "timeout", "超时"]) {
        "vlm_timeout"
    } else if has(&[
        "hevc",
        "h.265",
        "videowidth=0",
        "videowidth === 0",
        "codec",
        "解码",
        "yuv420p10le",
    ]) {
        "codec"
    } else if has(&[
        "sqlite",
        "database is locked",
        "disk full",
        "no space left",
        "permission denied",
        "access is denied",
        "磁盘空间",
        "权限",
        "只读",
        "无法写入",
        "存储目录",
    ]) {
        "storage"
    } else if has(&[
        "json",
        "choices[0]",
        "空文本",
        "empty response",
        "empty content",
    ]) {
        "vlm_bad_response"
    } else if has(&[
        "connect",
        "dns",
        "proxy",
        "tls",
        "10061",
        "网络连接",
        "连接拒绝",
        "certificate",
    ]) {
        "network"
    } else if has(&["ffmpeg", "ffprobe", "未找到", "exit code", "组件缺失"]) {
        "ffmpeg"
    } else if status.is_some() {
        "vlm_http"
    } else if module.contains("queue") || has(&["任务队列", "任务已取消"]) {
        "queue"
    } else {
        "unknown"
    };
    let (summary, suggestion, action) = category_rule(category);
    ErrorClassification {
        category: category.into(),
        summary: if category == "vlm_http" && status.is_some_and(|s| s >= 500) {
            format!("模型接口服务异常 (HTTP {})", status.unwrap())
        } else {
            summary.into()
        },
        suggested_fix: suggestion.into(),
        action_target: action.into(),
        http_status: status,
    }
}

#[derive(Default)]
struct DiagnosticState {
    known_secrets: BTreeSet<String>,
    last_cleanup: Option<(PathBuf, NaiveDate)>,
    maintenance_error: Option<String>,
}
pub struct Diagnostics {
    store: Arc<AppStore>,
    app: Option<AppHandle>,
    state: Mutex<DiagnosticState>,
}
struct ConfigSnapshot {
    root: PathBuf,
    settings: Value,
    providers: Value,
}
impl Diagnostics {
    /// Construction never needs a Tokio runtime. The maintenance worker holds only a Weak.
    pub fn new(store: Arc<AppStore>, app: Option<AppHandle>) -> Arc<Self> {
        let service = Arc::new(Self {
            store,
            app,
            state: Mutex::new(DiagnosticState::default()),
        });
        if let Err(error) = service.run_maintenance() {
            service.maintenance_failed(&error);
        }
        let weak = Arc::downgrade(&service);
        if let Err(error) = std::thread::Builder::new()
            .name("videoscan-diagnostics".into())
            .spawn(move || loop {
                std::thread::sleep(until_next_maintenance());
                let Some(service) = weak.upgrade() else {
                    break;
                };
                if let Err(error) = service.run_maintenance() {
                    service.maintenance_failed(&error);
                }
            })
        {
            service.maintenance_failed(&anyhow!(error).context("无法启动诊断日志清理线程"));
        }
        service
    }
    fn lock(&self) -> Result<MutexGuard<'_, DiagnosticState>> {
        self.state
            .lock()
            .map_err(|_| anyhow!("诊断日志锁已损坏，请重新启动应用"))
    }
    /// Never feed a diagnostic write failure back into record()/the runtime error sink.
    fn maintenance_failed(&self, error: &anyhow::Error) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let redactor = SecretRedactor {
            secrets: state.known_secrets.clone(),
            ..Default::default()
        };
        let clean = redactor.text(&format!("{error:#}"), 0);
        eprintln!("诊断日志维护失败：{clean}");
        state.maintenance_error = Some(clean);
    }
    fn emit_update(&self, id: Option<&str>) {
        if let Some(app) = &self.app {
            if let Err(error) = app.emit("diagnostics-updated", json!({ "errorId": id })) {
                // No recursive logging, and do not turn a successfully persisted error into failure.
                eprintln!(
                    "诊断事件通知失败：{}",
                    sanitize_secrets(&format!("{error:#}"))
                );
            }
        }
    }
    /// Remember ephemeral connection-test credentials even when the user discards
    /// the provider draft. Values stay in memory only; no plaintext registry is written.
    pub fn remember_secrets(&self, values: &[String]) -> Result<()> {
        let mut state = self.lock()?;
        let mut redactor = SecretRedactor {
            secrets: state.known_secrets.clone(),
            ..Default::default()
        };
        for value in values {
            redactor.add(value);
        }
        state.known_secrets = redactor.secrets;
        Ok(())
    }
    pub fn run_maintenance(&self) -> Result<usize> {
        let mut state = self.lock()?;
        self.store.with_connection(|conn| {
            let (config, _) = refresh_redactor(conn, &mut state)?;
            let removed = maintain_logs(&config.root, Local::now().date_naive(), &mut state)?;
            prune_error_rows(conn)?;
            state.maintenance_error = None;
            Ok(removed)
        })
    }
    pub fn record(&self, context: ErrorContext) -> Result<ErrorLogItem> {
        let item = {
            let mut state = self.lock()?;
            self.store.with_connection(|conn| {
                let (config, redactor) = refresh_redactor(conn, &mut state)?;
                maintain_logs(&config.root, Local::now().date_naive(), &mut state)?;
                let raw = if context.raw_error.is_empty() {
                    if context.message.is_empty() { context.summary.as_str() } else { context.message.as_str() }
                } else { context.raw_error.as_str() };
                let classification = classify_with_context(&redactor.text(raw, 0), &context.module, &context.stage, context.http_status);
                let severity = match if context.severity.is_empty() { context.level.as_str() } else { context.severity.as_str() } {
                    "warn" | "warning" => "warn", "fatal" => "fatal", _ => "error",
                };
                let mut metadata = if !context.context.is_null() { context.context.clone() }
                    else if context.context_json.trim().is_empty() { json!({}) }
                    else { serde_json::from_str(&context.context_json).unwrap_or_else(|_| json!({ "text": context.context_json })) };
                if !metadata.is_object() { metadata = json!({ "details": metadata }); }
                metadata.as_object_mut().expect("object").insert("module".into(), json!(context.module));
                let mut item = ErrorLogItem {
                    id: Uuid::new_v4().to_string(), occurred_at: Utc::now().to_rfc3339(),
                    category: classification.category, severity: severity.into(), stage: context.stage.clone(),
                    video_id: context.video_id.clone(), video_name: context.video_name.clone(), task_id: context.task_id.clone(),
                    provider_name: context.provider_name.clone(), model_name: context.model_name.clone(),
                    http_status: classification.http_status,
                    summary: if !context.summary.is_empty() { context.summary.clone() }
                        else if !context.message.is_empty() { context.message.clone() } else { classification.summary },
                    raw_error: raw.to_owned(), suggested_fix: classification.suggested_fix,
                    action_target: classification.action_target,
                    context_json: serde_json::to_string(&metadata)?,
                };
                enrich_error(conn, &config, &mut item)?;
                let item: ErrorLogItem = redactor.typed(&item)?;
                let log = json!({
                    "ts": item.occurred_at, "level": item.severity, "module": context.module,
                    "message": item.summary, "videoId": item.video_id, "taskId": item.task_id,
                    "meta": { "errorId": item.id, "category": item.category, "stage": item.stage,
                        "providerName": item.provider_name, "modelName": item.model_name,
                        "httpStatus": item.http_status, "rawError": item.raw_error,
                        "context": serde_json::from_str::<Value>(&item.context_json)? }
                });
                append_log(&config.root, &redactor, log)?;
                let tx = conn.unchecked_transaction().context("开始诊断错误写入事务失败")?;
                tx.execute(
                    "INSERT INTO error_logs(id,occurred_at,category,severity,stage,video_id,video_name,task_id,provider_name,model_name,http_status,summary,raw_error,suggested_fix,action_target,context_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                    params![item.id,item.occurred_at,item.category,item.severity,item.stage,item.video_id,item.video_name,item.task_id,item.provider_name,item.model_name,item.http_status,item.summary,item.raw_error,item.suggested_fix,item.action_target,item.context_json],
                ).context("写入诊断错误记录失败")?;
                prune_error_rows(&tx)?;
                tx.commit().context("提交诊断错误记录失败")?;
                Ok(item)
            })?
        };
        self.emit_update(Some(&item.id));
        Ok(item)
    }
    /// Running messages go to JSONL only; failures/warnings requiring analysis use record().
    pub fn record_message(
        &self,
        module: &str,
        level: &str,
        message: &str,
        meta: Option<Value>,
    ) -> Result<()> {
        let mut state = self.lock()?;
        self.store.with_connection(|conn| {
            let (config, redactor) = refresh_redactor(conn, &mut state)?;
            maintain_logs(&config.root, Local::now().date_naive(), &mut state)?;
            let video_id = meta.as_ref().and_then(|m| m.get("videoId")).cloned();
            let task_id = meta.as_ref().and_then(|m| m.get("taskId")).cloned();
            append_log(
                &config.root,
                &redactor,
                json!({
                    "ts": Utc::now().to_rfc3339(), "level": level, "module": module,
                    "message": message, "videoId": video_id, "taskId": task_id, "meta": meta,
                }),
            )
        })
    }
    pub fn get_error_analysis(
        &self,
        days: Option<u32>,
        limit: Option<usize>,
    ) -> Result<ErrorAnalysisReport> {
        let days = window_days(days.unwrap_or(7));
        let limit = limit.unwrap_or(50).clamp(1, MAX_ERROR_ROWS);
        let mut state = self.lock()?;
        self.store.with_connection(|conn| {
            let (_, redactor) = refresh_redactor(conn, &mut state)?;
            let errors = query_errors(conn, days)?
                .iter()
                .map(|e| redactor.typed(e))
                .collect::<Result<Vec<ErrorLogItem>>>()?;
            Ok(analyze_errors(&errors, days, limit))
        })
    }
    pub fn get_error(&self, id: &str) -> Result<Option<ErrorLogItem>> {
        let mut state = self.lock()?;
        self.store.with_connection(|conn| {
            let (_, redactor) = refresh_redactor(conn, &mut state)?;
            let item = conn
                .query_row(
                    &format!("SELECT {ERROR_COLUMNS} FROM error_logs WHERE id=?1"),
                    [id],
                    error_row,
                )
                .optional()
                .context("读取诊断错误详情失败")?;
            item.map(|item| redactor.typed(&item)).transpose()
        })
    }
    pub fn clear_error_logs(&self) -> Result<usize> {
        let count = {
            let _state = self.lock()?;
            self.store.with_connection(|conn| {
                Ok(conn
                    .execute("DELETE FROM error_logs", [])
                    .context("清空诊断错误记录失败")?)
            })?
        };
        self.emit_update(None);
        Ok(count)
    }

    pub fn export_diagnostic_report(&self, dest_zip_path: &Path, days: u32) -> Result<String> {
        let days = window_days(days);
        let destination = diagnostic_destination(dest_zip_path)?;
        // Serialize exports against log appends; obtain the current root from the same
        // connection as the SQL snapshot rather than retaining the construction-time path.
        let mut state = self.lock()?;
        let (config, redactor, errors, queue, row_counts) = self.store.with_connection(|conn| {
            let (config, redactor) = refresh_redactor(conn, &mut state)?;
            maintain_logs(&config.root, Local::now().date_naive(), &mut state)?;
            let errors = query_errors(conn, days)?
                .iter()
                .map(|e| redactor.typed(e))
                .collect::<Result<Vec<ErrorLogItem>>>()?;
            let queue = queue_snapshot(conn, &config.settings)?;
            let counts = table_counts(conn)?;
            Ok((config, redactor, errors, queue, counts))
        })?;
        let settings: AppSettings =
            serde_json::from_value(config.settings.clone()).context("解析诊断组件配置失败")?;
        let tools = tools_snapshot(&settings, &config.root);
        let storage = self
            .store
            .get_storage_stats()
            .context("采集诊断磁盘统计失败")?;
        let snapshot = redactor.value(json!({
            "generatedAt": Utc::now().to_rfc3339(), "appVersion": env!("CARGO_PKG_VERSION"),
            "os": { "name": std::env::consts::OS, "family": std::env::consts::FAMILY,
                "arch": std::env::consts::ARCH, "version": os_version() },
            "dataDir": config.root.to_string_lossy(), "storage": storage, "databaseRows": row_counts,
            "queue": queue, "tools": tools, "settings": config.settings, "providers": config.providers,
            "diagnosticMaintenanceError": state.maintenance_error,
            "security": { "redacted": true, "databaseIncluded": false, "backupsIncluded": false,
                "logRetentionDays": LOG_RETENTION_DAYS, "maxLogFileBytes": MAX_LOG_BYTES,
                "rawQueueMessagesExcluded":true,
                "queueActivitySource": "SQLite task states (runtime semaphore usage is not sampled)" }
        }), 0, false);
        let analysis = analyze_errors(&errors, days, 30);
        let markdown = render_diagnosis(&analysis, &snapshot)?;
        let temp = destination
            .parent()
            .context("诊断报告目标目录无效")?
            .join(format!(".videoscan-diagnostic-{}.zip", Uuid::new_v4()));
        let result = (|| -> Result<()> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&temp).context("创建临时诊断报告失败")?;
            let mut archive = ZipWriter::new(file);
            write_zip_text(
                &mut archive,
                "diagnosis-report.md",
                &redactor.text(&markdown, 0),
            )?;
            write_zip_text(
                &mut archive,
                "errors.json",
                &redactor.json(serde_json::to_value(&errors)?)?,
            )?;
            write_zip_text(
                &mut archive,
                "system-snapshot.json",
                &redactor.json(snapshot)?,
            )?;
            let since = Utc::now() - chrono::Duration::days(days as i64);
            let oldest = since.with_timezone(&Local).date_naive();
            let today = Local::now().date_naive();
            for (path, date, _) in allowed_logs(&config.root)? {
                if date < oldest || date > today {
                    continue;
                }
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .context("诊断日志文件名无效")?;
                // Only strict allowlisted .jsonl files; no recursive walk, DB, backup or media bytes.
                write_zip_log(
                    &mut archive,
                    &path,
                    &format!("logs/{name}"),
                    since,
                    &redactor,
                )?;
            }
            let file = archive.finish().context("完成诊断 ZIP 目录失败")?;
            file.sync_all().context("同步诊断 ZIP 失败")?;
            drop(file);
            fs::rename(&temp, &destination).context("安装诊断报告到目标路径失败")?;
            Ok(())
        })();
        if let Err(error) = result {
            let cleanup = fs::remove_file(&temp);
            if let Err(cleanup) = cleanup {
                if cleanup.kind() != std::io::ErrorKind::NotFound {
                    return Err(error).context(format!("同时清理临时诊断报告失败：{cleanup:#}"));
                }
            }
            // Intentionally return the entire chain; never call record() on this failure.
            return Err(error);
        }
        Ok(destination.to_string_lossy().into_owned())
    }
}
fn until_next_maintenance() -> Duration {
    let now = Local::now();
    let next = now
        .date_naive()
        .succ_opt()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|d| Local.from_local_datetime(&d).earliest());
    next.and_then(|n| (n - now).to_std().ok())
        .unwrap_or(Duration::from_secs(60))
        .min(Duration::from_secs(60))
        .max(Duration::from_millis(50))
}
fn config_snapshot(conn: &Connection) -> Result<ConfigSnapshot> {
    let db_file: String = conn
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |r| r.get(0),
        )
        .context("读取当前诊断数据目录失败")?;
    let root = Path::new(&db_file)
        .parent()
        .context("当前数据库目录无效")?
        .to_path_buf();
    let settings: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key='app_settings'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let mut settings: Value = match settings {
        Some(raw) => serde_json::from_str(&raw).context("读取诊断设置快照失败")?,
        None => serde_json::to_value(AppSettings::default())?,
    };
    let object = settings
        .as_object_mut()
        .context("诊断设置快照必须是 JSON 对象")?;
    let storage = object.entry("storage").or_insert_with(|| json!({}));
    storage
        .as_object_mut()
        .context("诊断存储设置必须是 JSON 对象")?
        .insert("dataDir".into(), json!(root.to_string_lossy()));
    if object
        .get("workspaceDir")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        object.insert(
            "workspaceDir".into(),
            json!(root.join("projects").to_string_lossy()),
        );
    }
    let mut stmt = conn.prepare("SELECT json_object('id',id,'name',name,'baseUrl',base_url,'apiKey',api_key,'models',json(models_json),'pricePerMillionRmb',price_per_million_rmb,'timeoutSec',timeout_sec,'enabled',json(CASE WHEN enabled<>0 THEN 'true' ELSE 'false' END),'lastLatencyMs',last_latency_ms,'headers',json(headers_json)) FROM providers ORDER BY id")?;
    let raw = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let providers = raw
        .iter()
        .map(|s| serde_json::from_str(s).context("读取诊断供应商快照失败"))
        .collect::<Result<Vec<Value>>>()?;
    Ok(ConfigSnapshot {
        root,
        settings,
        providers: Value::Array(providers),
    })
}
fn refresh_redactor(
    conn: &Connection,
    state: &mut DiagnosticState,
) -> Result<(ConfigSnapshot, SecretRedactor)> {
    let config = config_snapshot(conn)?;
    let mut redactor = SecretRedactor {
        secrets: state.known_secrets.clone(),
        ..Default::default()
    };
    redactor.collect(&config.settings, false);
    redactor.collect(&config.providers, false);
    // Keep earlier keys in memory, too: a removed/replaced provider may appear in old logs.
    state.known_secrets = redactor.secrets.clone();
    Ok((config, redactor))
}
fn enrich_error(conn: &Connection, config: &ConfigSnapshot, item: &mut ErrorLogItem) -> Result<()> {
    if item.video_name.is_none() {
        if let Some(id) = &item.video_id {
            item.video_name = conn
                .query_row("SELECT filename FROM videos WHERE id=?1", [id], |r| {
                    r.get(0)
                })
                .optional()
                .context("读取错误关联视频名称失败")?;
        }
    }
    let route = match item.stage.as_str() {
        "overview" => "overview",
        "detail" => "detail",
        "enrich" | "merge" => "merge",
        "ask" => "ask",
        _ => return Ok(()),
    };
    // A scheduled task may intentionally use a different provider/model than the
    // global settings. Resolve from its persisted, task-local route before falling
    // back to the default; malformed task routing must not falsely name another model.
    let task_routing = if let Some(id) = item.task_id.as_deref() {
        conn.query_row(
            "SELECT routing_override_json FROM task_queue WHERE id=?1",
            [id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .context("读取诊断任务专属路由失败")?
        .flatten()
        .map(|raw| serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({})))
    } else {
        None
    };
    let routing = task_routing
        .as_ref()
        .or_else(|| config.settings.get("modelRouting"));
    if let Some(route) = routing.and_then(|v| v.get(route)) {
        if item.model_name.is_none() {
            item.model_name = route
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if item.provider_name.is_none() {
            let provider_id = route.get("providerId").and_then(Value::as_str);
            item.provider_name = config
                .providers
                .as_array()
                .and_then(|providers| {
                    providers
                        .iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == provider_id)
                })
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .or(provider_id)
                .map(str::to_owned);
        }
    }
    Ok(())
}
fn prune_error_rows(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM error_logs WHERE id IN (SELECT id FROM error_logs ORDER BY julianday(occurred_at) DESC,id DESC LIMIT -1 OFFSET ?1)", [MAX_ERROR_ROWS as i64])
        .context("限制诊断错误记录容量失败")?;
    Ok(())
}
const ERROR_COLUMNS: &str = "id,occurred_at,category,severity,stage,video_id,video_name,task_id,provider_name,model_name,http_status,summary,raw_error,suggested_fix,action_target,context_json";
fn error_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ErrorLogItem> {
    Ok(ErrorLogItem {
        id: row.get(0)?,
        occurred_at: row.get(1)?,
        category: row.get(2)?,
        severity: row.get(3)?,
        stage: row.get(4)?,
        video_id: row.get(5)?,
        video_name: row.get(6)?,
        task_id: row.get(7)?,
        provider_name: row.get(8)?,
        model_name: row.get(9)?,
        http_status: row.get(10)?,
        summary: row.get(11)?,
        raw_error: row.get(12)?,
        suggested_fix: row.get(13)?,
        action_target: row.get(14)?,
        context_json: row.get(15)?,
    })
}
fn window_days(days: u32) -> u32 {
    days.clamp(1, 3650)
}
fn query_errors(conn: &Connection, days: u32) -> Result<Vec<ErrorLogItem>> {
    let since = (Utc::now() - chrono::Duration::days(window_days(days) as i64)).to_rfc3339();
    let mut stmt = conn.prepare(&format!("SELECT {ERROR_COLUMNS} FROM error_logs WHERE julianday(occurred_at)>=julianday(?1) ORDER BY julianday(occurred_at) DESC,id DESC"))?;
    let items = stmt
        .query_map([since], error_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(items)
}
fn analyze_errors(errors: &[ErrorLogItem], days: u32, limit: usize) -> ErrorAnalysisReport {
    let mut categories = BTreeMap::<String, ErrorCategoryStat>::new();
    for item in errors {
        let stat = categories
            .entry(item.category.clone())
            .or_insert_with(|| ErrorCategoryStat {
                category: item.category.clone(),
                label: category_rule(&item.category).0.into(),
                count: 0,
                latest_at: item.occurred_at.clone(),
                top_suggestion: item.suggested_fix.clone(),
                action_target: item.action_target.clone(),
            });
        stat.count += 1;
        if item.occurred_at > stat.latest_at {
            stat.latest_at = item.occurred_at.clone();
        }
    }
    let mut categories: Vec<_> = categories.into_values().collect();
    categories.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.latest_at.cmp(&a.latest_at))
            .then_with(|| a.category.cmp(&b.category))
    });
    let total = errors.len();
    let health = if total == 0 {
        "healthy"
    } else if total >= 10 || errors.iter().any(|e| e.severity == "fatal") {
        "critical"
    } else {
        "warning"
    };
    let headline = if total == 0 {
        format!("近 {days} 天未记录到运行错误，当前状态健康。")
    } else {
        format!(
            "近 {days} 天共发生 {total} 次错误或告警，主要原因为{}。",
            categories
                .iter()
                .take(2)
                .map(|s| s.label.as_str())
                .collect::<Vec<_>>()
                .join("与")
        )
    };
    ErrorAnalysisReport {
        total_errors: total,
        window_days: days,
        health_level: health.into(),
        headline,
        categories,
        recent_errors: errors.iter().take(limit).cloned().collect(),
    }
}

fn parse_log_filename(name: &str) -> Option<(NaiveDate, u32)> {
    let stem = name.strip_prefix("videoscan-")?.strip_suffix(".jsonl")?;
    let (date, shard) = match stem.split_once('.') {
        None => (stem, 0),
        Some((date, number)) => {
            let shard: u32 = number.parse().ok()?;
            if shard == 0 || number != shard.to_string() {
                return None;
            }
            (date, shard)
        }
    };
    if date.len() != 10 {
        return None;
    }
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    if date.format("%Y-%m-%d").to_string() != stem.split('.').next()? {
        return None;
    }
    Some((date, shard))
}
fn is_link(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Also reject junctions/reparse points, not just Unix-style symbolic links.
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}
fn logs_directory(root: &Path) -> Result<PathBuf> {
    let logs = root.join("logs");
    match fs::symlink_metadata(&logs) {
        Ok(metadata) => ensure!(
            metadata.is_dir() && !is_link(&metadata),
            "诊断日志目录不可为链接或普通文件"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&logs).context("创建诊断日志目录失败")?;
            let metadata = fs::symlink_metadata(&logs)?;
            ensure!(
                metadata.is_dir() && !is_link(&metadata),
                "诊断日志目录不安全"
            );
        }
        Err(error) => return Err(error).context("读取诊断日志目录失败"),
    }
    Ok(logs)
}
fn allowed_logs(root: &Path) -> Result<Vec<(PathBuf, NaiveDate, u32)>> {
    let logs = logs_directory(root)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(&logs).context("枚举诊断日志失败")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((date, shard)) = name.to_str().and_then(parse_log_filename) else {
            continue;
        };
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.is_file() && !is_link(&metadata) {
            files.push((entry.path(), date, shard));
        }
    }
    files.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)));
    Ok(files)
}
fn maintain_logs(root: &Path, today: NaiveDate, state: &mut DiagnosticState) -> Result<usize> {
    if state
        .last_cleanup
        .as_ref()
        .is_some_and(|(dir, day)| dir == root && *day == today)
    {
        return Ok(0);
    }
    // Retain exactly fourteen local calendar dates, including today's active log.
    let oldest = today
        .checked_sub_days(Days::new(LOG_RETENTION_DAYS - 1))
        .context("日志保留日期无效")?;
    let mut removed = 0;
    for (path, date, _) in allowed_logs(root)? {
        if date < oldest {
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_file() && !is_link(&metadata) {
                fs::remove_file(&path)
                    .with_context(|| format!("清理历史诊断日志失败：{}", path.display()))?;
                removed += 1;
            }
        }
    }
    state.last_cleanup = Some((root.to_path_buf(), today));
    Ok(removed)
}
fn append_log(root: &Path, redactor: &SecretRedactor, entry: Value) -> Result<()> {
    let entry = redactor.value(entry, 0, false);
    let serialized = sanitize_secrets(&serde_json::to_string(&entry)?);
    if serialized.len() as u64 + 1 <= MAX_LOG_BYTES {
        return append_log_line(root, &serialized);
    }
    // A huge stderr/metadata chain must not violate the shard limit or be silently cut.
    // Persist reconstructable JSON fragments; the complete error also stays in SQLite.
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < serialized.len() {
        let mut end = (start + MAX_LOG_BYTES as usize / 8).min(serialized.len());
        while !serialized.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(&serialized[start..end]);
        start = end;
    }
    let id = Uuid::new_v4().to_string();
    for (index, chunk) in chunks.iter().enumerate() {
        let fragment = json!({ "ts": entry.get("ts"), "level": entry.get("level"), "module": entry.get("module"),
            "videoId": entry.get("videoId"), "taskId": entry.get("taskId"), "message": "超长结构化日志（无损分段）",
            "meta": { "fragmentId": id, "part": index + 1, "parts": chunks.len(), "jsonFragment": chunk } });
        // The complete serialized source was already sanitized; do not reinterpret partial JSON.
        append_log_line(root, &serde_json::to_string(&fragment)?)?;
    }
    Ok(())
}
fn append_log_line(root: &Path, serialized: &str) -> Result<()> {
    ensure!(
        serialized.len() as u64 + 1 <= MAX_LOG_BYTES,
        "诊断日志分段超过 20 MiB 限制"
    );
    ensure!(
        !serialized.contains('\n') && !serialized.contains('\r'),
        "诊断日志必须每行一个 JSON 对象"
    );
    let today = Local::now().date_naive();
    let logs = logs_directory(root)?;
    let mut shard = 0;
    for entry in fs::read_dir(&logs)? {
        let entry = entry?;
        if let Some((date, number)) = entry.file_name().to_str().and_then(parse_log_filename) {
            if date == today {
                shard = shard.max(number);
            }
        }
    }
    loop {
        let suffix = if shard == 0 {
            String::new()
        } else {
            format!(".{shard}")
        };
        let path = logs.join(format!(
            "videoscan-{}{suffix}.jsonl",
            today.format("%Y-%m-%d")
        ));
        let exists = match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                ensure!(
                    metadata.is_file() && !is_link(&metadata),
                    "诊断日志文件不可为链接或目录"
                );
                if metadata.len().saturating_add(serialized.len() as u64 + 1) > MAX_LOG_BYTES {
                    shard = shard.checked_add(1).context("当日日志分片编号已耗尽")?;
                    continue;
                }
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error).context("读取诊断日志分片失败"),
        };
        let file = OpenOptions::new()
            .append(true)
            .create_new(!exists)
            .open(&path);
        let mut file = match file {
            Err(error) if !exists && error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            result => result.with_context(|| format!("打开诊断日志失败：{}", path.display()))?,
        };
        ensure!(!is_link(&file.metadata()?), "诊断日志文件不安全");
        file.write_all(serialized.as_bytes())
            .context("写入结构化诊断日志失败")?;
        file.write_all(b"\n")?;
        file.sync_data().context("同步诊断日志到磁盘失败")?;
        return Ok(());
    }
}

fn diagnostic_destination(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("zip")),
        "诊断报告须使用 .zip 扩展名"
    );
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let parent = absolute.parent().context("诊断报告目标路径无效")?;
    fs::create_dir_all(parent).context("创建诊断报告目标目录失败")?;
    let destination =
        fs::canonicalize(parent)?.join(absolute.file_name().context("诊断报告文件名无效")?);
    match fs::symlink_metadata(&destination) {
        Ok(metadata) => ensure!(
            metadata.is_file() && !is_link(&metadata),
            "诊断报告目标不可为链接或目录"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("检查诊断报告目标失败"),
    }
    Ok(destination)
}
fn queue_snapshot(conn: &Connection, settings: &Value) -> Result<Value> {
    let mut stmt = conn.prepare("SELECT json_object('id',id,'videoId',video_id,'projectId',project_id,'taskKind',task_kind,'status',status,'currentStage',current_stage,'progress',progress,'position',position,'retryCount',retry_count,'errorMessage',CASE WHEN error_message IS NULL THEN NULL ELSE '原始队列错误未打包，完整脱敏根因见 errors.json / errorId' END,'lastStatusNote',NULL,'errorCategory',error_category,'errorId',error_id,'createdAt',created_at,'updatedAt',updated_at) FROM task_queue ORDER BY position,id")?;
    let raw = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let tasks = raw
        .iter()
        .map(|s| serde_json::from_str::<Value>(s).context("解析诊断队列快照失败"))
        .collect::<Result<Vec<_>>>()?;
    let running = tasks
        .iter()
        .filter(|t| t.get("status").and_then(Value::as_str) == Some("running"))
        .count();
    let extracting = tasks
        .iter()
        .filter(|t| {
            t.get("status").and_then(Value::as_str) == Some("running")
                && t.get("currentStage")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s == "extract" || s == "detail_extract")
        })
        .count();
    Ok(
        json!({ "tasks": tasks, "runningTaskCount": running, "extractStageTaskCount": extracting,
        "modelStageTaskCount": running - extracting,
        "extractLimit": settings.pointer("/concurrency/maxExtractWorkers").and_then(Value::as_u64).unwrap_or(2),
        "vlmLimit": settings.pointer("/concurrency/maxVlmWorkers").and_then(Value::as_u64).unwrap_or(3) }),
    )
}
fn table_counts(conn: &Connection) -> Result<BTreeMap<String, u64>> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let tables = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut counts = BTreeMap::new();
    for table in tables {
        let quoted = table.replace('"', "\"\"");
        let count: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM \"{quoted}\""), [], |r| {
                r.get(0)
            })?;
        counts.insert(table, count.max(0) as u64);
    }
    Ok(counts)
}
fn report_zip_options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o600)
}
fn write_zip_text(zip: &mut ZipWriter<File>, name: &str, text: &str) -> Result<()> {
    zip.start_file(name, report_zip_options())?;
    zip.write_all(text.as_bytes())?;
    Ok(())
}
fn write_zip_log(
    zip: &mut ZipWriter<File>,
    path: &Path,
    name: &str,
    since: DateTime<Utc>,
    redactor: &SecretRedactor,
) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !is_link(&metadata),
        "拒绝读取链接诊断日志"
    );
    let mut reader = BufReader::new(File::open(path).context("读取待导出的诊断日志失败")?);
    zip.start_file(name, report_zip_options())?;
    let mut line = Vec::new();
    loop {
        line.clear();
        // Fail closed on a corrupt/oversized legacy line instead of copying arbitrary binary files.
        let read = reader
            .by_ref()
            .take(MAX_LOG_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        ensure!(
            line.len() as u64 <= MAX_LOG_BYTES,
            "待导出的诊断日志单行超过 20 MiB"
        );
        let text = std::str::from_utf8(&line).context("诊断日志不是 UTF-8 文本，已拒绝原样导出")?;
        if text.trim().is_empty() {
            continue;
        }
        let mut value: Value =
            serde_json::from_str(text).context("诊断日志不是有效 JSONL，已拒绝原样导出")?;
        ensure!(value.is_object(), "诊断日志行必须是 JSON 对象");
        if value.pointer("/meta/fragmentId").is_some() {
            if let Some(fragment) = value.pointer_mut("/meta/jsonFragment") {
                if let Some(text) = fragment.as_str() {
                    *fragment = Value::String(redactor.fragment(text));
                }
            }
        }
        if value
            .get("ts")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|at| at.with_timezone(&Utc) < since)
        {
            continue;
        }
        let clean = redactor.value(value, 0, false);
        let serialized = sanitize_secrets(&serde_json::to_string(&clean)?);
        zip.write_all(serialized.as_bytes())?;
        zip.write_all(b"\n")?;
    }
    Ok(())
}
fn render_diagnosis(analysis: &ErrorAnalysisReport, snapshot: &Value) -> Result<String> {
    let mut out = format!("# VideoScan 运行诊断报告\n\n- 应用版本：{}\n- 生成时间：{}\n- 时间范围：近 {} 天\n- 健康状态：{}\n- 诊断结论：{}\n\n> 本报告已在写盘前与导出前双重脱敏。所有供应商 API Key、Header 值和 URL 凭据均已隐藏。不包含运行数据库、数据备份 ZIP 或原视频。\n\n",
        env!("CARGO_PKG_VERSION"), Utc::now().to_rfc3339(), analysis.window_days, analysis.health_level, analysis.headline);
    for (title, key) in [
        ("系统与 OS", "os"),
        ("FFmpeg / FFprobe 版本与路径", "tools"),
        ("磁盘统计", "storage"),
        ("数据库表行数（不含内容）", "databaseRows"),
        ("脱敏设置（含并发与阶段模型路由）", "settings"),
        ("脱敏供应商列表（所有自定义 Header 值均隐藏）", "providers"),
    ] {
        out.push_str(&format!(
            "## {title}\n\n```json\n{}\n```\n\n",
            serde_json::to_string_pretty(&snapshot[key])?
        ));
    }
    out.push_str("## 错误分类统计\n\n| 类别 | 次数 | 最近发生 | 建议 | 跳转目标 |\n| --- | ---: | --- | --- | --- |\n");
    for category in &analysis.categories {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            category.label,
            category.count,
            category.latest_at,
            category.top_suggestion.replace('|', " / "),
            category.action_target
        ));
    }
    if analysis.categories.is_empty() {
        out.push_str("| 无记录 | 0 | — | 当前状态健康 | — |\n");
    }
    out.push_str("\n## 最近 30 条报错详情\n\n");
    for error in &analysis.recent_errors {
        out.push_str(&format!("### {} · {}\n\n- ID：{}\n- 类别 / 严重程度：{} / {}\n- 阶段：{}\n- 视频：{}\n- 任务：{}\n- 供应商 / 模型：{} / {}\n- HTTP 状态：{}\n- 建议：{}\n- 跳转目标：{}\n\n``````text\n{}\n``````\n\n脱敏上下文：\n```json\n{}\n```\n\n",
            error.occurred_at, error.summary, error.id, error.category, error.severity, error.stage,
            error.video_name.as_deref().or(error.video_id.as_deref()).unwrap_or("—"), error.task_id.as_deref().unwrap_or("—"),
            error.provider_name.as_deref().unwrap_or("—"), error.model_name.as_deref().unwrap_or("—"),
            error.http_status.map(|s| s.to_string()).unwrap_or_else(|| "—".into()), error.suggested_fix, error.action_target,
            error.raw_error, error.context_json));
    }
    out.push_str(&format!("## 最近队列任务状态\n\n```json\n{}\n```\n\n> 活跃数来自持久化任务状态，不冒充实时信号量槽位统计；精确运行状态以应用任务队列为准。\n", serde_json::to_string_pretty(&snapshot["queue"])?));
    Ok(out)
}

/// Component/version probes have a deadline: a broken user-configured executable
/// must not hang diagnostic export forever. This never invokes a shell for FFmpeg.
fn bounded_command(mut command: std::process::Command) -> Result<String> {
    use std::process::Stdio;
    use std::time::Instant;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().context("启动组件版本探测失败")?;
    let stdout = child.stdout.take().context("读取版本探测 stdout 失败")?;
    let stderr = child.stderr.take().context("读取版本探测 stderr 失败")?;
    let (sender, receiver) = std::sync::mpsc::channel();
    for (is_stderr, pipe) in [
        (false, Box::new(stdout) as Box<dyn Read + Send>),
        (true, Box::new(stderr) as Box<dyn Read + Send>),
    ] {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe
                .take(64 * 1024)
                .read_to_end(&mut bytes)
                .map(|_| String::from_utf8_lossy(&bytes).into_owned());
            let _ = sender.send((is_stderr, result));
        });
    }
    drop(sender);
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let kill = child.kill();
                let wait = child.wait();
                bail!("组件版本探测超过 3 秒，已终止（kill={kill:?}, wait={wait:?}）");
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error).context("等待组件版本探测失败");
            }
        }
    };
    let mut output = String::new();
    let mut errors = String::new();
    for _ in 0..2 {
        let (is_stderr, text) = receiver
            .recv_timeout(Duration::from_millis(500))
            .context("读取组件版本输出超时")?;
        let text = text.context("读取组件版本输出失败")?;
        if is_stderr {
            errors = text;
        } else {
            output = text;
        }
    }
    ensure!(
        status.success(),
        "组件版本探测失败 ({status})：{errors}\n{output}"
    );
    if output.trim().is_empty() {
        output = errors;
    }
    ensure!(!output.trim().is_empty(), "组件版本探测未返回内容");
    Ok(output)
}
fn tools_snapshot(settings: &AppSettings, root: &Path) -> Value {
    fn tool(configured: &str, root: &Path, name: &str) -> Value {
        let mut candidates = Vec::new();
        if !configured.trim().is_empty() {
            candidates.push(PathBuf::from(configured));
        }
        candidates.push(root.join("bin").join(if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        }));
        if let Ok(path) = which::which(name) {
            candidates.push(path);
        }
        let mut checked = BTreeSet::new();
        let mut errors = Vec::new();
        for candidate in candidates {
            if !checked.insert(candidate.clone()) {
                continue;
            }
            let mut command = ffmpeg_installer::hidden_command(&candidate);
            command.arg("-version");
            match bounded_command(command)
                .with_context(|| format!("检测 {name} 路径 {} 失败", candidate.display()))
            {
                Ok(version) => {
                    return json!({ "found": true, "path": candidate.to_string_lossy(),
                    "version": version.lines().next().unwrap_or_default(), "probeErrors": errors })
                }
                Err(error) => errors.push(format!("{error:#}")),
            }
        }
        json!({ "found": false, "path": configured, "version": "", "probeErrors": errors })
    }
    json!({ "ffmpeg": tool(&settings.ffmpeg_path, root, "ffmpeg"), "ffprobe": tool(&settings.ffprobe_path, root, "ffprobe") })
}
fn os_version() -> Value {
    #[cfg(windows)]
    {
        // `cmd /C ver` emits the localized system code page (GBK on zh-CN), which
        // used to produce mojibake like “Microsoft Windows [汾 10.0.19045]”.
        // Query the pure-ASCII .NET version string instead; the fallback filters
        // every non-ASCII byte so the report can never contain U+FFFD.
        let mut command = ffmpeg_installer::hidden_command("powershell");
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[System.Environment]::OSVersion.Version.ToString()",
        ]);
        if let Ok(text) = bounded_command(command) {
            let ascii: String = text.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').collect();
            if !ascii.trim().is_empty() {
                return json!({ "text": ascii.trim() });
            }
        }
        let mut fallback = ffmpeg_installer::hidden_command(
            std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()),
        );
        fallback.args(["/D", "/C", "ver"]);
        let text = match bounded_command(fallback) {
            Ok(text) => text
                .chars()
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .collect::<String>(),
            Err(error) => format!("{} ({error:#})", std::env::consts::OS),
        };
        return json!({ "text": text.trim() });
    }
    #[cfg(not(windows))]
    {
        let mut command = ffmpeg_installer::hidden_command("uname");
        command.args(["-s", "-r"]);
        match bounded_command(command) {
            Ok(text) => json!({ "text": text.trim() }),
            Err(error) => json!({ "text": std::env::consts::OS, "probeError": format!("{error:#}") }),
        }
    }
}

#[cfg(test)]
#[path = "diagnostics_tests.rs"]
mod tests;
