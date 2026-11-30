//! OpenAI-compatible multi-provider client with per-request routing, retry and cancellation.

use crate::models::{
    ModelEndpoint, ProviderConfig, ResolvedModelRoute, StageModelRoute, TokenUsage,
};
use crate::runtime;
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use futures_util::StreamExt;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum StreamDelta {
    /// Chain-of-thought: delta.reasoning_content / delta.reasoning, or text inside
    /// a `…` block carried inside delta.content.
    Reasoning(String),
    /// Final answer text: delta.content outside any thinking block.
    Content(String),
}

/// Streaming state machine that splits `…` blocks embedded in a content
/// stream. Tag text may straddle chunk boundaries, so a short tail is held back
/// until it can be proven not to be (part of) a tag prefix.
#[derive(Debug, Default)]
struct ThinkTagSplitter {
    in_think: bool,
    pending: String,
}

/// Longest suffix of `text` that equals a proper prefix of `tag` (bytes are safe:
/// both tags are pure ASCII).
fn partial_tag_suffix_len(text: &str, tag: &str) -> usize {
    let bytes = text.as_bytes();
    let tag = tag.as_bytes();
    for keep in (1..tag.len().min(bytes.len())).rev() {
        if &bytes[bytes.len() - keep..] == &tag[..keep] {
            return keep;
        }
    }
    0
}

impl ThinkTagSplitter {
    const OPEN: &'static str = "<think>";
    const CLOSE: &'static str = "</think>";
    fn feed(&mut self, text: &str) -> (String, String) {
        let mut combined = std::mem::take(&mut self.pending);
        combined.push_str(text);
        let mut reasoning = String::new();
        let mut content = String::new();
        let mut rest = combined.as_str();
        loop {
            let tag = if self.in_think { Self::CLOSE } else { Self::OPEN };
            match rest.find(tag) {
                Some(position) => {
                    let (head, tail) = rest.split_at(position);
                    if self.in_think {
                        reasoning.push_str(head);
                    } else {
                        content.push_str(head);
                    }
                    rest = &tail[tag.len()..];
                    self.in_think = !self.in_think;
                }
                None => {
                    let keep = partial_tag_suffix_len(rest, tag);
                    let emit = &rest[..rest.len() - keep];
                    if self.in_think {
                        reasoning.push_str(emit);
                    } else {
                        content.push_str(emit);
                    }
                    self.pending = rest[rest.len() - keep..].to_owned();
                    break;
                }
            }
        }
        (reasoning, content)
    }
    /// End of stream: flush any held-back partial tag into the current channel.
    fn flush(&mut self) -> String {
        let tail = std::mem::take(&mut self.pending);
        if self.in_think {
            String::new() // truncated thinking stays out of the visible answer
        } else {
            tail
        }
    }
}

#[derive(Clone)]
struct StreamCallback {
    on_delta: Arc<dyn Fn(&StreamDelta) + Send + Sync>,
    delivered: Arc<AtomicBool>,
    reasoning_text: Arc<std::sync::Mutex<String>>,
    splitter: Arc<std::sync::Mutex<ThinkTagSplitter>>,
}
tokio::task_local! { static STREAM_CALLBACK: StreamCallback; }

/// Stream a text-only merge while retaining non-streaming OpenAI-compatible providers.
/// Once content has arrived, a transport failure is not replayed (avoids duplicate billing).
pub async fn call_text_model_streaming<F: Fn(&str) + Send + Sync + 'static>(
    endpoint: &ModelEndpoint,
    system: &str,
    user: &str,
    options: &VisionRequestOptions,
    on_chunk: F,
) -> Result<VisionCallResult> {
    STREAM_CALLBACK
        .scope(
            StreamCallback {
                on_delta: Arc::new(move |delta| {
                    if let StreamDelta::Content(text) = delta {
                        on_chunk(text);
                    }
                }),
                delivered: Arc::new(AtomicBool::new(false)),
                reasoning_text: Arc::new(std::sync::Mutex::new(String::new())),
                splitter: Arc::new(std::sync::Mutex::new(ThinkTagSplitter::default())),
            },
            call_vision_model_with_options(endpoint, system, user, &[], 0, 90, options),
        )
        .await
}

/// Images + streaming reasoning/answer duals: used by ask-video. Fully wired into
/// the adaptive degrade ladder and the provider request pacer.
pub async fn call_vision_model_streaming<F>(
    endpoint: &ModelEndpoint,
    system_prompt: &str,
    user_prompt: &str,
    image_paths: &[String],
    resize_max_width: u32,
    jpeg_quality: u8,
    options: &VisionRequestOptions,
    on_delta: F,
) -> Result<VisionCallResult>
where
    F: Fn(&StreamDelta) + Send + Sync + 'static,
{
    let reasoning_text = Arc::new(std::sync::Mutex::new(String::new()));
    let observed = reasoning_text.clone();
    STREAM_CALLBACK
        .scope(
            StreamCallback {
                on_delta: Arc::new(move |delta| {
                    if let StreamDelta::Reasoning(text) = delta {
                        let mut sink = observed.lock().unwrap_or_else(|e| e.into_inner());
                        sink.push_str(text);
                    }
                    on_delta(delta);
                }),
                delivered: Arc::new(AtomicBool::new(false)),
                reasoning_text,
                splitter: Arc::new(std::sync::Mutex::new(ThinkTagSplitter::default())),
            },
            call_vision_model_with_options(
                endpoint,
                system_prompt,
                user_prompt,
                image_paths,
                resize_max_width,
                jpeg_quality,
                options,
            ),
        )
        .await
}

async fn response_text(response: reqwest::Response) -> Result<String, reqwest::Error> {
    let is_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if !is_stream {
        return response.text().await;
    }
    let callback = STREAM_CALLBACK.try_with(Clone::clone).ok();
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut usage = Value::Null;
    let mut model = String::new();
    let mut done = false;
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk?);
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<_> = buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data == "[DONE]" {
                done = true;
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(name) = value.get("model").and_then(Value::as_str) {
                model = name.into();
            }
            if value.get("usage").is_some_and(Value::is_object) {
                usage = value["usage"].clone();
            }
            // Reasoning models: DeepSeek-style delta.reasoning_content / .reasoning
            // and non-streaming message.reasoning_content / .reasoning aliases.
            let reasoning_delta = ["reasoning_content", "reasoning"]
                .iter()
                .find_map(|field| {
                    value
                        .pointer(&format!("/choices/0/delta/{field}"))
                        .or_else(|| value.pointer(&format!("/choices/0/message/{field}")))
                        .and_then(Value::as_str)
                });
            if let Some(text) = reasoning_delta {
                reasoning.push_str(text);
                if let Some(cb) = &callback {
                    (cb.on_delta)(&StreamDelta::Reasoning(text.to_owned()));
                }
            }
            if let Some(text) = value
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                // Embedded `…` blocks inside delta.content are split into
                // reasoning vs. answer by the streaming state machine.
                let (think_delta, content_delta) = match &callback {
                    Some(cb) => {
                        let mut splitter = cb.splitter.lock().unwrap_or_else(|e| e.into_inner());
                        splitter.feed(text)
                    }
                    None => (String::new(), text.to_owned()),
                };
                if !think_delta.is_empty() {
                    reasoning.push_str(&think_delta);
                    if let Some(cb) = &callback {
                        (cb.on_delta)(&StreamDelta::Reasoning(think_delta));
                    }
                }
                if !content_delta.is_empty() {
                    content.push_str(&content_delta);
                    if let Some(cb) = &callback {
                        cb.delivered.store(true, Ordering::SeqCst);
                        (cb.on_delta)(&StreamDelta::Content(content_delta));
                    }
                }
            }
            if value
                .pointer("/choices/0/finish_reason")
                .is_some_and(|v| !v.is_null())
            {
                done = true;
            }
        }
    }
    if let Some(cb) = &callback {
        let mut splitter = cb.splitter.lock().unwrap_or_else(|e| e.into_inner());
        let tail = splitter.flush();
        if !tail.is_empty() {
            content.push_str(&tail);
        }
    }
    // Missing completion marker must not turn a truncated response into a completed stage.
    if !done {
        return Ok(json!({"error":"流式响应在完成前中断","usage":usage}).to_string());
    }
    Ok(
        json!({"model":model,"choices":[{"message":{"content":content,"reasoning_content":reasoning}}],"usage":usage})
            .to_string(),
    )
}

#[derive(Debug, Clone)]
pub struct VisionCallResult {
    pub content: String,
    /// Chain-of-thought text when the model exposes it (empty otherwise).
    pub reasoning_content: String,
    pub usage: TokenUsage,
    pub elapsed_ms: u64,
    pub model_used: String,
    pub estimated_cost_rmb: f64,
}

#[derive(Debug, Clone)]
pub struct VisionRequestOptions {
    pub headers: BTreeMap<String, String>,
    /// Additional attempts after the initial request, clamped to the settings contract (0..=5).
    pub max_retries: u32,
    pub retry_base_delay_ms: u64,
    /// Provider pacing key (provider id / normalized base URL); empty disables pacing.
    pub provider_key: String,
    /// Per-provider request cooldown in ms (0 disables).
    pub request_cooldown_ms: u64,
    /// Extra 0..=N ms random jitter on top of the cooldown.
    pub request_jitter_ms: u64,
    pub price_per_million_rmb: f64,
}

impl Default for VisionRequestOptions {
    fn default() -> Self {
        Self {
            headers: BTreeMap::new(),
            max_retries: 3,
            retry_base_delay_ms: 1000,
            provider_key: String::new(),
            request_cooldown_ms: 0,
            request_jitter_ms: 0,
            price_per_million_rmb: 0.0,
        }
    }
}

/// Adaptive image-degrade ladder (spec §2.2A): L0 original → L1 light → L2 strong
/// → L3 batch/thin fallback. Applied pre-flight on payload size and at runtime on
/// provider rejections (413/too large/context limit) or timeouts with images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DegradeLevel {
    L0,
    L1,
    L2,
    L3,
}
impl DegradeLevel {
    fn step(self) -> Option<Self> {
        match self {
            Self::L0 => Some(Self::L1),
            Self::L1 => Some(Self::L2),
            Self::L2 => Some(Self::L3),
            Self::L3 => None,
        }
    }
    fn width(self) -> u32 {
        match self {
            Self::L0 => 0,
            Self::L1 => 1600,
            Self::L2 => 1200,
            Self::L3 => 1024,
        }
    }
    fn quality(self) -> u8 {
        match self {
            Self::L0 => 90,
            Self::L1 => 76,
            Self::L2 => 62,
            Self::L3 => 58,
        }
    }
    fn detail(self, configured: &str) -> &'static str {
        match self {
            Self::L0 => match configured {
                "low" => "low",
                "auto" => "auto",
                _ => "high",
            },
            Self::L1 => "auto",
            _ => "low",
        }
    }
    fn label(self) -> String {
        match self {
            Self::L0 => "L0（原图）".into(),
            Self::L1 => "L1（1600px / Q76）".into(),
            Self::L2 => "L2（1200px / Q62）".into(),
            Self::L3 => "L3（1024px / Q58 + 抽稀分批）".into(),
        }
    }
}

/// Hard pre-flight payload guards: total base64 of all images / largest single image.
const MAX_TOTAL_IMAGE_BASE64: usize = 10 * 1024 * 1024;
const MAX_SINGLE_IMAGE_BASE64: usize = 3_500_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureClass {
    PayloadTooLarge,
    ContextLimit,
    Timeout,
    RateLimit,
    Gateway,
    Auth,
    ContentFilter,
    BadResponse,
    Other,
}

/// Structured triage of a failed model call following the §2.2B recovery matrix.
fn classify_failure(error: &anyhow::Error) -> FailureClass {
    let text = format!("{error:#}").to_ascii_lowercase();
    if text.contains("模型返回空文本")
        || text.contains("缺少 choices")
        || text.contains("解析模型返回 json 失败")
        || text.contains("message.content 不是有效文本")
    {
        return FailureClass::BadResponse;
    }
    if text.contains("content_filter") || text.contains("safety") {
        return FailureClass::ContentFilter;
    }
    if text.contains("api key")
        || text.contains("invalid_api_key")
        || text.contains("insufficient_quota")
        || text.contains("欠费")
        || text.contains("余额")
        || text.contains("model_not_found")
        || text.contains("模型名称或接口路径不存在")
        || text.contains("无权限访问此模型")
    {
        return FailureClass::Auth;
    }
    if text.contains("payload_too_large")
        || text.contains("vlm_payload_too_large")
        || text.contains("context_length_exceeded")
        || text.contains("maximum context length")
        || text.contains("too many tokens")
        || text.contains("input is too long")
    {
        return FailureClass::ContextLimit;
    }
    if text.contains("too large")
        || text.contains("entity too large")
        || text.contains("image_size")
        || text.contains("file size")
        || text.contains("resolution")
        || text.contains("exceeds")
        || text.contains("body limit")
        || text.contains("max_images")
        || text.contains("too many images")
        || text.contains("pixel")
    {
        return FailureClass::PayloadTooLarge;
    }
    if text.contains("rate_limit")
        || text.contains("too many requests")
        || text.contains("限流")
        || text.contains("触发限流")
    {
        return FailureClass::RateLimit;
    }
    if text.contains("超时") || text.contains("timed out") {
        return FailureClass::Timeout;
    }
    if text.contains("connection reset")
        || text.contains("broken pipe")
        || text.contains("unexpected eof")
        || text.contains("incomplete message")
        || text.contains("connection closed")
        || text.contains("流式响应在完成前中断")
        || text.contains("网关")
    {
        return FailureClass::Gateway;
    }
    FailureClass::Other
}

fn truncate_for_log(text: &str) -> String {
    text.chars().take(120).collect::<String>()
}

fn report_degrade(attempt: u32, level: DegradeLevel, cause: &str) {
    runtime::report_retry(runtime::RetryNotice {
        retry_attempt: attempt,
        max_retries: 3,
        delay_ms: 0,
        http_status: None,
        reason: cause.to_owned(),
        custom_message: Some(format!(
            "⚡ {cause}，自动降级至 {} 重试 (第 {attempt}/3 次)…",
            level.label()
        )),
    });
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub model: String,
    pub message: String,
}

/// Resolve only by provider ID and that provider's model list. A missing/disabled provider
/// is an error rather than silently billing a different provider.
pub fn resolve_route(
    providers: &[ProviderConfig],
    route: &StageModelRoute,
) -> Result<ResolvedModelRoute> {
    let provider = providers
        .iter()
        .find(|provider| provider.id == route.provider_id)
        .ok_or_else(|| anyhow!("未找到模型供应商: {}", route.provider_id))?;
    if !provider.enabled {
        return Err(anyhow!("供应商「{}」已停用", provider.name));
    }
    validate_base_url(&provider.base_url)?;
    let model = route.model.trim();
    if model.is_empty() {
        return Err(anyhow!("请为供应商「{}」选择模型", provider.name));
    }
    if !provider.models.is_empty() && !provider.models.iter().any(|item| item == model) {
        return Err(anyhow!(
            "供应商「{}」的模型列表中不存在 {}",
            provider.name,
            model
        ));
    }
    Ok(ResolvedModelRoute {
        provider: provider.clone(),
        endpoint: ModelEndpoint {
            provider_name: provider.name.clone(),
            base_url: provider.base_url.clone(),
            api_key: provider.api_key.clone(),
            model: model.into(),
            image_detail: route.image_detail.clone(),
            temperature: route.temperature,
            max_tokens: route.max_tokens,
            timeout_sec: provider.timeout_sec,
        },
        price_per_million_rmb: provider.price_per_million_rmb.max(0.0),
    })
}

fn validate_base_url(base_url: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(base_url.trim()).context("模型 API Base URL 无效")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(anyhow!("模型 API Base URL 必须为 HTTP/HTTPS 地址"));
    }
    Ok(url)
}

fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.into()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

fn models_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let root = trimmed.strip_suffix("/chat/completions").unwrap_or(trimmed);
    if root.ends_with("/models") {
        root.into()
    } else {
        format!("{root}/models")
    }
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost")
        || host.eq_ignore_ascii_case("localhost.")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false)
}

fn client_for(base_url: &str, timeout_sec: u64) -> Result<reqwest::Client> {
    let url = validate_base_url(base_url)?;
    let mut builder =
        reqwest::Client::builder().timeout(Duration::from_secs(timeout_sec.clamp(1, 600)));
    if is_loopback_url(&url) {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

fn validate_credentials(
    base_url: &str,
    api_key: &str,
    custom: &BTreeMap<String, String>,
) -> Result<()> {
    let url = validate_base_url(base_url)?;
    let custom_auth = custom.iter().any(|(name, value)| {
        ["authorization", "x-api-key", "api-key"]
            .iter()
            .any(|header| name.eq_ignore_ascii_case(header))
            && !value.trim().is_empty()
    });
    // Local Ollama/OpenAI-compatible servers commonly run without credentials.
    if !is_loopback_url(&url) && api_key.trim().is_empty() && !custom_auth {
        return Err(anyhow!("API Key 为空，请在供应商设置中填写密钥后重试"));
    }
    Ok(())
}

fn request_headers(api_key: &str, custom: &BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    if !api_key.trim().is_empty() {
        headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", api_key.trim()))
                .context("API Key 含无效字符")?,
        );
    }
    for (name, value) in custom {
        headers.insert(
            HeaderName::from_bytes(name.as_bytes()).context("自定义 HTTP Header 名称无效")?,
            HeaderValue::from_str(value)
                .with_context(|| format!("自定义 HTTP Header 值无效: {name}"))?,
        );
    }
    Ok(headers)
}

fn encode_image_data_url(path: &Path, max_width: u32, jpeg_quality: u8) -> Result<String> {
    if max_width == 0 {
        let bytes = fs::read(path).with_context(|| format!("读取图片失败: {}", path.display()))?;
        // Validate the artifact before billing a model for an invalid image.
        image::load_from_memory(&bytes)
            .with_context(|| format!("图片产物无效: {}", path.display()))?;
        let mime = match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => "image/png",
            _ => "image/jpeg",
        };
        return Ok(format!("data:{mime};base64,{}", BASE64.encode(bytes)));
    }
    let rgb = image::open(path)
        .with_context(|| format!("解码图片失败: {}", path.display()))?
        .to_rgb8();
    let (width, height) = rgb.dimensions();
    let final_img = if width > max_width {
        let new_height = ((height as f64 * max_width as f64 / width as f64) as u32).max(1);
        image::imageops::resize(&rgb, max_width, new_height, FilterType::Lanczos3)
    } else {
        rgb
    };
    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, jpeg_quality.clamp(40, 100))
        .encode_image(&final_img)?;
    Ok(format!("data:image/jpeg;base64,{}", BASE64.encode(buf)))
}

/// Each attempt owns the HTTP permit through response-body reading. Cancellation drops
/// both send() and the body future. Backoff holds neither of the queue's channel locks.
/// Reasoning text from non-streaming replies: choices[0].message.reasoning_content
/// (DeepSeek style) or .reasoning (Anthropic/Gemini style).
fn message_reasoning(parsed: &Value) -> String {
    for pointer in [
        "/choices/0/message/reasoning_content",
        "/choices/0/message/reasoning",
    ] {
        if let Some(text) = parsed.pointer(pointer).and_then(Value::as_str) {
            if !text.trim().is_empty() {
                return text.to_owned();
            }
        }
    }
    String::new()
}

fn response_usage(parsed: &Value) -> TokenUsage {
    let prompt_tokens = parsed
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion_tokens = parsed
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens: parsed
            .pointer("/usage/total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(prompt_tokens.saturating_add(completion_tokens)),
    }
}

fn redact_request_text(
    text: &str,
    api_key: &str,
    options: &VisionRequestOptions,
    provider_name: &str,
) -> String {
    let values = std::iter::once(api_key.to_owned())
        .chain(options.headers.values().cloned())
        .collect::<Vec<_>>();
    let mut redactor = crate::diagnostics::SecretRedactor::default();
    // A provider display name that coincides with a short credential must stay
    // readable in error text; only its credential *fields* are masked.
    redactor.protect_display_name(provider_name);
    for value in &values {
        redactor.add(value);
    }
    redactor.text(text, 0)
}
async fn request_json(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: Option<&Value>,
    options: &VisionRequestOptions,
    provider_name: &str,
) -> Result<Value> {
    request_json_inner(client, url, api_key, body, options, provider_name)
        .await
        .map_err(|cause| {
            if runtime::is_graceful_pause(&cause) {
                cause
            } else {
                anyhow!(redact_request_text(
                    &format!("{cause:#}"),
                    api_key,
                    options,
                    provider_name
                ))
            }
        })
}
async fn request_json_inner(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: Option<&Value>,
    options: &VisionRequestOptions,
    provider_name: &str,
) -> Result<Value> {
    validate_credentials(url, api_key, &options.headers)?;
    let headers = request_headers(api_key, &options.headers)?;
    let token = runtime::token();
    let retries = options.max_retries.min(5);
    for attempt in 0..=retries {
        runtime::check_phase()?;
        let mut retry_after = None;
        let mut http_status = None;
        // Pacing happens BEFORE the VLM permit is acquired so a cooldown wait never
        // occupies a concurrency slot and stays cancellable end to end.
        runtime::provider_pacer()
            .wait_turn(
                &options.provider_key,
                options.request_cooldown_ms,
                options.request_jitter_ms,
                &token,
                &runtime::graceful_token(),
            )
            .await?;
        // Account the response and close any reached budget barrier before releasing
        // this slot to another scheduled request.
        let permit = runtime::acquire_vlm().await?;
        let result = {
            let mut request = if let Some(body) = body {
                client.post(url).json(body)
            } else {
                client.get(url)
            };
            request = request.headers(headers.clone());
            tokio::select! {
                biased;
                _ = token.cancelled() => return Err(anyhow!("任务已取消")),
                result = async {
                    let response = request.send().await?;
                    let status = response.status();
                    retry_after = response.headers().get(RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());
                    let text = response_text(response).await?;
                    Ok::<_, reqwest::Error>((status, text))
                } => result,
            }
        };
        let error = match result {
            Ok((status, text)) if status.is_success() => {
                let parsed: Value = serde_json::from_str(&text).with_context(|| {
                    format!(
                        "解析模型返回 JSON 失败: {}",
                        redact_request_text(&text, api_key, options, provider_name)
                            .chars()
                            .take(300)
                            .collect::<String>()
                    )
                })?;
                if body.is_some() {
                    let usage = response_usage(&parsed);
                    runtime::report_usage(
                        usage.total_tokens,
                        usage.total_tokens as f64 * options.price_per_million_rmb.max(0.0)
                            / 1_000_000.0,
                    )?;
                }
                if let Some(error) = parsed.get("error").filter(|error| !error.is_null()) {
                    return Err(anyhow!("模型接口报告错误：{error}"));
                }
                return Ok(parsed);
            }
            Ok((status, text)) => {
                if body.is_some() {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                        let usage = response_usage(&parsed);
                        runtime::report_usage(
                            usage.total_tokens,
                            usage.total_tokens as f64 * options.price_per_million_rmb.max(0.0)
                                / 1_000_000.0,
                        )?;
                    }
                }
                http_status = Some(status.as_u16());
                if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    // 429 pushes this provider's shared slot back so sibling workers
                    // stop hitting the same wall in the same second.
                    let penalty = retry_after
                        .map(|seconds| seconds.saturating_mul(1000))
                        .unwrap_or_else(|| 3_000 + u64::from(attempt.saturating_mul(2_000)));
                    runtime::provider_pacer()
                        .penalize(&options.provider_key, penalty);
                }
                let reason = match status.as_u16() {
                    401 => "API Key 无效或已过期 (HTTP 401)".to_string(),
                    403 => "API Key 无权限访问此模型 (HTTP 403)".to_string(),
                    404 => {
                        "模型名称或接口路径不存在 (HTTP 404)，请检查模型 ID 与 Base URL".to_string()
                    }
                    413 => "请求体过大 (HTTP 413 Payload Too Large)".to_string(),
                    429 => "模型接口触发限流 (HTTP 429 Too Many Requests)".to_string(),
                    _ => format!("模型接口返回 HTTP {}", status.as_u16()),
                };
                let error = anyhow!(
                    "{reason}：{}",
                    redact_request_text(&text, api_key, options, provider_name)
                        .chars()
                        .take(600)
                        .collect::<String>()
                );
                if !(status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()) {
                    return Err(error);
                }
                error
            }
            Err(error) => {
                // Timeouts and multi-hop gateway blips (connection reset / EOF / dropped
                // proxy) are retried; a stream that already delivered paid content is
                // never replayed to avoid double billing.
                let partial = STREAM_CALLBACK
                    .try_with(|cb| cb.delivered.load(Ordering::SeqCst))
                    .unwrap_or(false);
                let retryable = error.is_timeout()
                    || error.is_connect()
                    || is_gateway_disconnect(&error);
                if !retryable || partial {
                    return Err(error).context("请求模型接口失败");
                }
                if error.is_timeout() {
                    anyhow::Error::new(error).context("请求模型接口超时")
                } else {
                    anyhow::Error::new(error).context("网关或多跳代理连接瞬断")
                }
            }
        };
        drop(permit);
        if attempt == retries {
            return Err(error);
        }
        runtime::check_phase()?;
        let graceful = runtime::graceful_token();
        let delay = options
            .retry_base_delay_ms
            .max(1)
            .saturating_mul(1u64 << attempt)
            .min(60_000);
        let delay = retry_after
            .map(|seconds| seconds.saturating_mul(1000).min(60_000))
            .unwrap_or(delay);
        runtime::report_retry(runtime::RetryNotice {
            retry_attempt: attempt + 1,
            max_retries: retries,
            delay_ms: delay,
            http_status,
            reason: redact_request_text(&format!("{error:#}"), api_key, options, provider_name),
            custom_message: None,
        });
        tokio::select! {
            biased;
            _ = token.cancelled() => return Err(anyhow!("任务已取消")),
            _ = graceful.cancelled() => return Err(runtime::GracefulPause.into()),
            _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
        }
    }
    unreachable!("bounded retry loop returns on final attempt")
}

/// Multi-hop proxy/gateway transport failures that deserve an automatic retry.
/// reqwest's top-level Display only says "error sending request"; the real cause
/// (hyper's "connection reset"/"connection closed before message completed") lives
/// in the source chain, so walk it instead of matching the wrapper text only.
fn is_gateway_disconnect(error: &reqwest::Error) -> bool {
    const NEEDLES: [&str; 5] = [
        "connection reset",
        "broken pipe",
        "unexpected eof",
        "incomplete message",
        "connection closed",
    ];
    let mut source: Option<&dyn std::error::Error> = Some(error);
    while let Some(err) = source {
        let text = err.to_string().to_ascii_lowercase();
        if NEEDLES.iter().any(|needle| text.contains(needle)) {
            return true;
        }
        source = err.source();
    }
    false
}

pub async fn call_vision_model(
    endpoint: &ModelEndpoint,
    system_prompt: &str,
    user_prompt: &str,
    image_paths: &[String],
    resize_max_width: u32,
    jpeg_quality: u8,
) -> Result<VisionCallResult> {
    call_vision_model_with_options(
        endpoint,
        system_prompt,
        user_prompt,
        image_paths,
        resize_max_width,
        jpeg_quality,
        &VisionRequestOptions::default(),
    )
    .await
}

pub async fn call_vision_model_with_options(
    endpoint: &ModelEndpoint,
    system_prompt: &str,
    user_prompt: &str,
    image_paths: &[String],
    resize_max_width: u32,
    jpeg_quality: u8,
    options: &VisionRequestOptions,
) -> Result<VisionCallResult> {
    runtime::check_phase()?;
    if endpoint.model.trim().is_empty() {
        return Err(anyhow!("请先在设置中填写视觉模型名称 (model)"));
    }
    validate_credentials(&endpoint.base_url, &endpoint.api_key, &options.headers)?;
    // Reject invalid custom headers before reading or encoding any images.
    request_headers(&endpoint.api_key, &options.headers)?;
    let client = client_for(&endpoint.base_url, endpoint.timeout_sec)?;
    let t0 = Instant::now();
    let token = runtime::token();
    let has_images = !image_paths.is_empty();

    let mut level = DegradeLevel::L0;
    let mut degrade_attempt = 0u32;
    let mut empty_retried = false;
    loop {
        let (data_urls, total_bytes, largest) =
            prepare_images(&token, level, image_paths, resize_max_width, jpeg_quality).await?;
        // Pre-flight payload guard: shrink before the gateway can reject us.
        let oversize_reason = if total_bytes > MAX_TOTAL_IMAGE_BASE64 {
            Some(format!(
                "单次请求图片体积 {:.1} MB 较大",
                total_bytes as f64 / 1_048_576.0
            ))
        } else if largest > MAX_SINGLE_IMAGE_BASE64 && level == DegradeLevel::L0 {
            Some(format!("单张图片体积 {:.1} MB 较大", largest as f64 / 1_048_576.0))
        } else {
            None
        };
        if let Some(reason) = oversize_reason {
            if let Some(next) = level.step() {
                degrade_attempt += 1;
                level = next;
                report_degrade(degrade_attempt, level, &reason);
                continue;
            }
        }
        let detail_mode = level.detail(&endpoint.image_detail);
        let mut content_parts = vec![json!({ "type": "text", "text": user_prompt })];
        for data_url in &data_urls {
            content_parts.push(
                json!({ "type": "image_url", "image_url": { "url": data_url, "detail": detail_mode } }),
            );
        }
        let mut messages = Vec::new();
        if !system_prompt.trim().is_empty() {
            messages.push(json!({ "role": "system", "content": system_prompt }));
        }
        // Text-only merge and connectivity probes also work with providers rejecting array content.
        let user_content = if content_parts.len() == 1 {
            Value::String(user_prompt.into())
        } else {
            Value::Array(content_parts)
        };
        messages.push(json!({ "role": "user", "content": user_content }));
        let mut body = json!({ "model": endpoint.model.trim(), "messages": messages,
            "temperature": endpoint.temperature, "max_tokens": endpoint.max_tokens });
        if STREAM_CALLBACK.try_with(|_| ()).is_ok() {
            body["stream"] = json!(true);
            body["stream_options"] = json!({"include_usage":true});
        }
        let parsed = request_json(
            &client,
            &chat_completions_url(&endpoint.base_url),
            &endpoint.api_key,
            Some(&body),
            options,
            &endpoint.provider_name,
        )
        .await;
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                let failure = classify_failure(&error);
                let cause = format!("{error:#}")
                    .chars()
                    .take(160)
                    .collect::<String>();
                match failure {
                    FailureClass::PayloadTooLarge | FailureClass::ContextLimit => {
                        if let Some(next) = level.step() {
                            degrade_attempt += 1;
                            level = next;
                            let summary = if failure == FailureClass::ContextLimit {
                                "模型上下文长度超限"
                            } else {
                                "请求图片体积/像素超限"
                            };
                            report_degrade(
                                degrade_attempt,
                                level,
                                &format!("{summary}（{}）", truncate_for_log(&cause)),
                            );
                            continue;
                        }
                        return Err(error);
                    }
                    FailureClass::Timeout if has_images => {
                        if let Some(next) = level.step() {
                            degrade_attempt += 1;
                            level = next;
                            report_degrade(
                                degrade_attempt,
                                level,
                                &format!("网关请求超时（{}）", truncate_for_log(&cause)),
                            );
                            continue;
                        }
                        return Err(error);
                    }
                    _ => return Err(error),
                }
            }
        };
        let content = parsed
            .pointer("/choices/0/message/content")
            .ok_or_else(|| anyhow!("模型返回中缺少 choices[0].message.content"));
        let content = match content {
            Ok(content) => content,
            Err(error) => {
                if !empty_retried {
                    empty_retried = true;
                    runtime::report_retry(runtime::RetryNotice {
                        retry_attempt: 1,
                        max_retries: 1,
                        delay_ms: 0,
                        http_status: None,
                        reason: "模型返回空内容".into(),
                        custom_message: Some("⚡ 模型返回空内容，自动重试 1 次…".into()),
                    });
                    continue;
                }
                return Err(error);
            }
        };
        let content = if let Some(text) = content.as_str() {
            text.into()
        } else if let Some(parts) = content.as_array() {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            return Err(anyhow!("模型返回的 message.content 不是有效文本"));
        };
        if content.trim().is_empty() {
            if !empty_retried {
                empty_retried = true;
                runtime::report_retry(runtime::RetryNotice {
                    retry_attempt: 1,
                    max_retries: 1,
                    delay_ms: 0,
                    http_status: None,
                    reason: "模型返回空内容".into(),
                    custom_message: Some("⚡ 模型返回空内容，自动重试 1 次…".into()),
                });
                continue;
            }
            return Err(anyhow!("模型返回空文本，未保存为已完成结果"));
        }
        let usage = response_usage(&parsed);
        let reasoning_content = message_reasoning(&parsed);
        let total_tokens = usage.total_tokens;
        return Ok(VisionCallResult {
            content,
            reasoning_content,
            usage,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            model_used: parsed
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(endpoint.model.trim())
                .into(),
            estimated_cost_rmb: total_tokens as f64 * options.price_per_million_rmb.max(0.0)
                / 1_000_000.0,
        });
    }
}

/// Encode the request's images at the given degrade level. L3 thins large image
/// sets to at most three evenly spaced entries (batch/sparse fallback).
async fn prepare_images(
    token: &tokio_util::sync::CancellationToken,
    level: DegradeLevel,
    image_paths: &[String],
    base_width: u32,
    base_quality: u8,
) -> Result<(Vec<String>, usize, usize)> {
    if image_paths.is_empty() {
        return Ok((Vec::new(), 0, 0));
    }
    let width = if level == DegradeLevel::L0 {
        base_width
    } else {
        level.width()
    };
    let quality = if level == DegradeLevel::L0 {
        base_quality
    } else {
        level.quality()
    };
    let selected: Vec<String> = if level >= DegradeLevel::L3 && image_paths.len() > 3 {
        let count = image_paths.len();
        (0..3)
            .map(|index| index * count / 3)
            .filter(|index| *index < count)
            .map(|index| image_paths[index].clone())
            .collect()
    } else {
        image_paths.to_vec()
    };
    let worker_token = token.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        selected
            .iter()
            .map(|path| {
                if worker_token.is_cancelled() {
                    return Err(anyhow!("任务已取消"));
                }
                encode_image_data_url(Path::new(path), width, quality)
            })
            .collect::<Result<Vec<_>>>()
    });
    let images = tokio::select! {
        biased;
        _ = token.cancelled() => return Err(anyhow!("任务已取消")),
        result = encoded => result.context("编码图片任务失败")??,
    };
    let total_bytes = images.iter().map(|url| url.len()).sum();
    let largest = images.iter().map(|url| url.len()).max().unwrap_or(0);
    Ok((images, total_bytes, largest))
}

pub async fn fetch_provider_models(provider: &ProviderConfig) -> Result<Vec<String>> {
    let client = client_for(&provider.base_url, provider.timeout_sec)?;
    let options = VisionRequestOptions {
        headers: provider.headers.clone(),
        provider_key: provider.id.clone(),
        ..Default::default()
    };
    let response = request_json(
        &client,
        &models_url(&provider.base_url),
        &provider.api_key,
        None,
        &options,
        &provider.name,
    )
    .await?;
    let data = response
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("模型列表响应缺少 data 数组"))?;
    let mut models: Vec<_> = data
        .iter()
        .filter_map(|model| model.get("id").and_then(Value::as_str))
        .filter(|id| !id.trim().is_empty())
        .map(str::to_string)
        .collect();
    models.sort();
    models.dedup();
    Ok(models)
}

pub async fn test_provider_connection(
    provider: &ProviderConfig,
    model: Option<&str>,
) -> Result<ConnectionTestResult> {
    let model = model
        .filter(|model| !model.trim().is_empty())
        .or_else(|| provider.models.first().map(String::as_str))
        .ok_or_else(|| anyhow!("请先选择要测试的模型或拉取模型列表"))?;
    let route = StageModelRoute {
        provider_id: provider.id.clone(),
        model: model.into(),
        max_tokens: 32,
        ..Default::default()
    };
    let mut resolved = resolve_route(std::slice::from_ref(provider), &route)?;
    resolved.endpoint.timeout_sec = provider.timeout_sec.clamp(1, 30);
    let options = VisionRequestOptions {
        headers: provider.headers.clone(),
        price_per_million_rmb: provider.price_per_million_rmb,
        ..Default::default()
    };
    let result = call_vision_model_with_options(
        &resolved.endpoint,
        "You are a connectivity test.",
        "Reply with OK only.",
        &[],
        0,
        85,
        &options,
    )
    .await?;
    Ok(ConnectionTestResult {
        ok: true,
        latency_ms: result.elapsed_ms,
        model: result.model_used,
        message: result.content.trim().chars().take(80).collect(),
    })
}

pub async fn test_model_endpoint(endpoint: &ModelEndpoint) -> Result<String> {
    let mut probe = endpoint.clone();
    probe.max_tokens = 32;
    probe.timeout_sec = probe.timeout_sec.clamp(1, 30);
    let result = call_vision_model(
        &probe,
        "You are a connectivity test.",
        "Reply with OK only.",
        &[],
        0,
        85,
    )
    .await?;
    Ok(format!(
        "连接成功 · 模型 {} · 延迟 {}ms · 回复: {}",
        result.model_used,
        result.elapsed_ms,
        result.content.trim().chars().take(40).collect::<String>()
    ))
}

/// Remove inline chain-of-thought blocks (```...```, <thinking>, <reasoning>)
/// that reasoning models emit before the JSON body. An unclosed block (truncated
/// output) drops everything after its opening tag.
pub fn split_reasoning(text: &str) -> (String, String) {
    const OPENS: [&str; 3] = ["<think>", "<thinking>", "<reasoning>"];
    const CLOSES: [&str; 3] = ["</think>", "</thinking>", "</reasoning>"];
    let mut reasoning = String::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'scan: while let Some(position) = rest.find('<') {
        out.push_str(&rest[..position]);
        let tail = &rest[position..];
        for (open, close) in OPENS.iter().zip(CLOSES.iter()) {
            if let Some(remainder) = tail.strip_prefix(open) {
                match remainder.find(close) {
                    Some(end) => {
                        reasoning.push_str(&remainder[..end]);
                        rest = &remainder[end + close.len()..];
                    }
                    None => {
                        // Truncated reasoning tail: keep it as reasoning, drop from body.
                        reasoning.push_str(remainder);
                        return (reasoning, out);
                    }
                }
                continue 'scan;
            }
        }
        out.push('<');
        rest = &rest[position + 1..];
    }
    out.push_str(rest);
    (reasoning, out)
}

/// Body text with all reasoning blocks removed.
pub fn strip_reasoning_blocks(text: &str) -> String {
    split_reasoning(text).1
}

/// Repair trailing commas (",}" / ",]") that strict JSON parsers reject but some
/// models emit inside large generated structures.
fn repair_trailing_commas(json: &str) -> String {
    let bytes = json.as_bytes();
    let mut out = String::with_capacity(json.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b',' {
            let mut peek = index + 1;
            while peek < bytes.len() && (bytes[peek] == b' ' || bytes[peek] == b'\n' || bytes[peek] == b'\r' || bytes[peek] == b'\t') {
                peek += 1;
            }
            if peek < bytes.len() && (bytes[peek] == b'}' || bytes[peek] == b']') {
                index += 1; // skip the comma
                continue;
            }
        }
        out.push(byte as char);
        index += 1;
    }
    out
}

/// Extract a JSON object from a raw or fenced model reply. Reasoning blocks are
/// stripped first so reasoning-model replies still parse; trailing commas are
/// repaired as a last resort before giving up.
pub fn extract_json_value(text: &str) -> Option<Value> {
    let cleaned = strip_reasoning_blocks(text);
    let trimmed = cleaned.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if value.is_object() {
            return Some(value);
        }
    }
    if let Some(start) = trimmed.find("```") {
        let rest = &trimmed[start + 3..];
        let body = &rest[rest.find('\n').map(|idx| idx + 1).unwrap_or(0)..];
        if let Some(end) = body.rfind("```") {
            if let Ok(value) = serde_json::from_str::<Value>(body[..end].trim()) {
                if value.is_object() {
                    return Some(value);
                }
            }
        }
    }
    if let (Some(first), Some(last)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if last > first {
            if let Ok(value) = serde_json::from_str::<Value>(&trimmed[first..=last]) {
                if value.is_object() {
                    return Some(value);
                }
            }
            let repaired = repair_trailing_commas(&trimmed[first..=last]);
            if let Ok(value) = serde_json::from_str::<Value>(&repaired) {
                if value.is_object() {
                    return Some(value);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::Semaphore;
    use tokio_util::sync::CancellationToken;

    async fn read_request(socket: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0u8; 4096];
            let count = socket.read(&mut chunk).await.unwrap();
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..count]);
            if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..end]);
                let length = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    break;
                }
            }
        }
        String::from_utf8(bytes).unwrap()
    }

    async fn respond(socket: &mut TcpStream, status: u16, value: Value) {
        let body = value.to_string();
        socket.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    }

    fn ok_response() -> Value {
        json!({ "model": "vision", "choices": [{ "message": { "content": "OK" } }],
            "usage": { "prompt_tokens": 9, "completion_tokens": 1 } })
    }

    fn context() -> runtime::RuntimeContext {
        runtime::RuntimeContext {
            token: CancellationToken::new(),
            extract_slots: Arc::new(Semaphore::new(1)),
            vlm_slots: Arc::new(Semaphore::new(1)),
            extract_active: Arc::new(AtomicUsize::new(0)),
            vlm_active: Arc::new(AtomicUsize::new(0)),
        }
    }

    #[tokio::test]
    async fn unsaved_draft_and_retry_errors_redact_actual_opaque_request_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for status in [400, 400, 429, 400] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                assert!(request.contains("K_draft_a7b9"));
                assert!(request.contains("H_draft_c2d8"));
                respond(
                    &mut socket,
                    status,
                    json!({"error":"rejected K_draft_a7b9 / H_draft_c2d8; original root cause"}),
                )
                .await;
            }
        });
        let provider = ProviderConfig {
            id: "draft".into(),
            name: "unsaved provider".into(),
            base_url: format!("http://{address}/v1"),
            api_key: "K_draft_a7b9".into(),
            models: vec!["vision".into()],
            enabled: true,
            headers: BTreeMap::from([("X-Route-Label".into(), "H_draft_c2d8".into())]),
            ..Default::default()
        };
        let first = fetch_provider_models(&provider).await.unwrap_err();
        let second = test_provider_connection(&provider, None).await.unwrap_err();
        let route = resolve_route(
            std::slice::from_ref(&provider),
            &StageModelRoute {
                provider_id: provider.id.clone(),
                model: "vision".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let notices = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let saved = notices.clone();
        let options = VisionRequestOptions {
            headers: provider.headers.clone(),
            max_retries: 1,
            retry_base_delay_ms: 1,
            ..Default::default()
        };
        let third = runtime::retry_scope(
            Arc::new(move |notice| saved.lock().unwrap().push(notice.message())),
            call_vision_model_with_options(&route.endpoint, "system", "user", &[], 0, 85, &options),
        )
        .await
        .unwrap_err();
        for error in [first, second, third] {
            let raw = format!("{error:#}");
            assert!(!raw.contains("K_draft_a7b9"));
            assert!(!raw.contains("H_draft_c2d8"));
            assert!(raw.contains("original root cause"));
            assert!(raw.contains("400"));
        }
        let notices = notices.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert!(!notices[0].contains("K_draft_a7b9"));
        assert!(!notices[0].contains("H_draft_c2d8"));
        drop(notices);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn streaming_emits_reasoning_and_content_deltas_from_both_protocols() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let think_open = "<think>";
        let think_close = "</think>";
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            assert!(request.contains("\"stream\":true"));
            let body = format!(
                "data: {}

data: {}

data: {}

data: {}

data: {}

data: [DONE]

",
                // Protocol 1: DeepSeek-style delta.reasoning_content fields.
                json!({"model":"reasoning-model","choices":[{"delta":{"reasoning_content":"先分析"}}]}),
                json!({"choices":[{"delta":{"reasoning_content":"画面结构…"}}]}),
                json!({"choices":[{"delta":{"content":"答案在 [00:04]。"}}]}),
                json!({"choices":[{"delta":{"content":"结束"},"finish_reason":"stop"}]}),
                json!({"usage":{"prompt_tokens":10,"completion_tokens":6,"total_tokens":16},"choices":[]})
            );
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK
Content-Type: text/event-stream
Content-Length: {}
Connection: close

",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            for chunk in body.as_bytes().chunks(9) {
                socket.write_all(chunk).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "reasoning-model".into(),
            ..Default::default()
        };
        let deltas = Arc::new(std::sync::Mutex::new(Vec::<StreamDelta>::new()));
        let received = deltas.clone();
        let result = call_vision_model_streaming(
            &endpoint,
            "system",
            "user",
            &[],
            0,
            90,
            &VisionRequestOptions::default(),
            move |delta| received.lock().unwrap().push(delta.clone()),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(result.content, "答案在 [00:04]。结束");
        assert_eq!(result.reasoning_content, "先分析画面结构…");
        assert_eq!(result.usage.total_tokens, 16);
        {
            let deltas = deltas.lock().unwrap();
            assert!(
                deltas
                    .iter()
                    .filter(|delta| matches!(delta, StreamDelta::Reasoning(text) if text.contains("画面结构")))
                    .count()
                    >= 1
            );
            assert!(deltas.iter().any(|delta| matches!(delta, StreamDelta::Content(text) if text.contains("00:04"))));
        }

        // Protocol 2: inline {think_open}…{think_close} blocks inside delta.content.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let open_tag = think_open.clone();
        let close_tag = think_close.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            // The open tag itself is split across two SSE chunks to exercise the
            // holdback state machine.
            let body = format!(
                "data: {}

data: {}

data: {}

data: [DONE]

",
                json!({"choices":[{"delta":{"content": format!("{open_tag}推理")}}]}),
                json!({"choices":[{"delta":{"content": format!("完成{close_tag}正文")}}]}),
                json!({"choices":[{"delta":{"content":"回答"},"finish_reason":"stop"}]})
            );
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK
Content-Type: text/event-stream
Content-Length: {}
Connection: close

",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "reasoning-model".into(),
            ..Default::default()
        };
        let deltas = Arc::new(std::sync::Mutex::new(Vec::<StreamDelta>::new()));
        let received = deltas.clone();
        let result = call_vision_model_streaming(
            &endpoint,
            "system",
            "user",
            &[],
            0,
            90,
            &VisionRequestOptions::default(),
            move |delta| received.lock().unwrap().push(delta.clone()),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(result.content, "正文回答");
        assert_eq!(result.reasoning_content, "推理完成");
        {
            let deltas = deltas.lock().unwrap();
            assert!(deltas.iter().any(|delta| matches!(delta, StreamDelta::Reasoning(text) if text.contains("推理"))));
            assert!(deltas.iter().any(|delta| matches!(delta, StreamDelta::Content(text) if text.contains("正文"))));
        }
    }

    #[tokio::test]
    async fn streaming_preserves_split_utf8_usage_and_real_chunks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            assert!(request.contains("\"stream\":true"));
            let body = format!(
                "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"model":"stream-model","choices":[{"delta":{"content":"真实"}}]}),
                json!({"choices":[{"delta":{"content":"流式"},"finish_reason":"stop"}]}),
                json!({"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14},"choices":[]})
            );
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).as_bytes()).await.unwrap();
            for chunk in body.as_bytes().chunks(7) {
                socket.write_all(chunk).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        let chunks = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let received = chunks.clone();
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "stream-model".into(),
            ..Default::default()
        };
        let result = call_text_model_streaming(
            &endpoint,
            "system",
            "merge",
            &VisionRequestOptions::default(),
            move |text| received.lock().unwrap().push(text.into()),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(result.content, "真实流式");
        assert_eq!(result.usage.total_tokens, 14);
        assert_eq!(*chunks.lock().unwrap(), vec!["真实", "流式"]);
    }

    #[tokio::test]
    async fn retries_headers_model_list_and_connection_test() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut times = Vec::new();
            for index in 0..6 {
                let (mut socket, _) = listener.accept().await.unwrap();
                times.push(Instant::now());
                let request = read_request(&mut socket).await;
                assert!(request.to_ascii_lowercase().contains("x-test: custom"));
                if index == 3 {
                    assert!(request.starts_with("GET /v1/models "));
                    respond(&mut socket, 200, json!({ "data": [{ "id": "vision" }, { "id": "vision" }, { "id": "text" }] })).await;
                } else {
                    let status = match index {
                        0 => 429,
                        1 => 503,
                        5 => 400,
                        _ => 200,
                    };
                    respond(
                        &mut socket,
                        status,
                        if status == 200 {
                            ok_response()
                        } else {
                            json!({ "error": "retry test" })
                        },
                    )
                    .await;
                }
            }
            assert!(times[1].duration_since(times[0]) >= Duration::from_millis(15));
            assert!(times[2].duration_since(times[1]) >= Duration::from_millis(35));
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "vision".into(),
            ..Default::default()
        };
        let headers = BTreeMap::from([("X-Test".into(), "custom".into())]);
        let options = VisionRequestOptions {
            headers: headers.clone(),
            max_retries: 2,
            retry_base_delay_ms: 20,
            price_per_million_rmb: 20.0,
            ..Default::default()
        };
        let notices = Arc::new(std::sync::Mutex::new(Vec::<runtime::RetryNotice>::new()));
        let observed = notices.clone();
        let result = runtime::retry_scope(
            Arc::new(move |notice| observed.lock().unwrap().push(notice)),
            call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options),
        )
        .await
        .unwrap();
        {
            let notices = notices.lock().unwrap();
            assert_eq!(notices.len(), 2);
            assert_eq!(notices[0].http_status, Some(429));
            assert_eq!(notices[1].http_status, Some(503));
            assert_eq!(notices[0].retry_attempt, 1);
            assert_eq!(notices[1].retry_attempt, 2);
            assert_eq!(notices[0].max_retries, 2);
            assert_eq!(notices[0].delay_ms, 20);
            assert_eq!(notices[1].delay_ms, 40);
            assert!(notices[0].message().contains("HTTP 429"));
            assert!(notices[0].message().contains("第 1/2 次重试"));
        }
        assert_eq!(result.usage.total_tokens, 10);
        assert_eq!(result.content, "OK");
        assert!((result.estimated_cost_rmb - 0.0002).abs() < 0.000001);
        let provider = ProviderConfig {
            id: "test".into(),
            base_url: endpoint.base_url.clone(),
            models: vec!["vision".into()],
            headers,
            ..Default::default()
        };
        assert_eq!(
            fetch_provider_models(&provider).await.unwrap(),
            vec!["text", "vision"]
        );
        assert!(
            test_provider_connection(&provider, Some("vision"))
                .await
                .unwrap()
                .ok
        );
        let error = call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("400")); // Permanent errors get no retry.
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn permanent_auth_and_model_errors_fail_without_backoff_or_retry_notice() {
        for (status, reason) in [
            (401, "API Key 无效或已过期"),
            (403, "无权限"),
            (404, "模型名称或接口路径不存在"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let count = Arc::new(AtomicUsize::new(0));
            let seen = count.clone();
            let server = tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    read_request(&mut socket).await;
                    seen.fetch_add(1, Ordering::SeqCst);
                    respond(
                        &mut socket,
                        status,
                        json!({"error":{"message":"permanent configuration error"}}),
                    )
                    .await;
                }
            });
            let endpoint = ModelEndpoint {
                base_url: format!("http://{address}/v1"),
                model: "test".into(),
                ..Default::default()
            };
            let options = VisionRequestOptions {
                max_retries: 5,
                retry_base_delay_ms: 60_000,
                ..Default::default()
            };
            let notices = Arc::new(AtomicUsize::new(0));
            let reported = notices.clone();
            let error = tokio::time::timeout(
                Duration::from_secs(2),
                runtime::retry_scope(
                    Arc::new(move |_| {
                        reported.fetch_add(1, Ordering::SeqCst);
                    }),
                    call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options),
                ),
            )
            .await
            .expect("永久错误不可退避等待")
            .unwrap_err();
            assert!(format!("{error:#}").contains(reason));
            assert!(format!("{error:#}").contains("permanent configuration error"));
            assert_eq!(count.load(Ordering::SeqCst), 1);
            assert_eq!(notices.load(Ordering::SeqCst), 0);
            server.abort();
            let _ = server.await;
        }
    }

    #[tokio::test]
    async fn invalid_url_and_empty_remote_key_fail_before_encoding_or_network() {
        for (base_url, expected) in [
            ("file:///invalid-api", "Base URL"),
            ("https://provider.invalid/v1", "API Key 为空"),
        ] {
            let endpoint = ModelEndpoint {
                base_url: base_url.into(),
                model: "vision".into(),
                api_key: String::new(),
                ..Default::default()
            };
            let error =
                call_vision_model(&endpoint, "", "test", &["missing-image.jpg".into()], 0, 80)
                    .await
                    .unwrap_err();
            assert!(format!("{error:#}").contains(expected));
            assert!(!format!("{error:#}").contains("读取图片失败"));
        }
        assert!(validate_credentials("http://localhost:11434/v1", "", &BTreeMap::new()).is_ok());
        assert!(validate_credentials(
            "https://provider.invalid/v1",
            "",
            &BTreeMap::from([("x-api-key".into(), "custom-key".into())])
        )
        .is_ok());
    }

    #[tokio::test]
    async fn retry_notice_is_delivered_before_sleep_and_backoff_holds_no_http_slot() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            respond(&mut socket, 429, json!({"error":"wait for quota"})).await;
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "vision".into(),
            ..Default::default()
        };
        let context = context();
        let observed = context.clone();
        let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = notices.clone();
        let options = VisionRequestOptions {
            max_retries: 5,
            retry_base_delay_ms: 60_000,
            ..Default::default()
        };
        let reporter: runtime::RetryReporter = Arc::new(move |notice| {
            assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 0);
            received.lock().unwrap().push(notice);
            // Cancelling inside the notice proves it is delivered before the 60 second sleep.
            observed.token.cancel();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            runtime::scope(
                context,
                runtime::retry_scope(
                    reporter,
                    call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options),
                ),
            ),
        )
        .await
        .unwrap();
        assert!(format!("{:#}", result.unwrap_err()).contains("取消"));
        assert_eq!(notices.lock().unwrap().len(), 1);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_drops_a_stalled_response_body_and_releases_http_slot() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100000\r\n\r\n{").await.unwrap();
            ready_tx.send(()).unwrap();
            let mut buffer = [0u8; 1];
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(3), socket.read(&mut buffer))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "vision".into(),
            ..Default::default()
        };
        let context = context();
        let observed = context.clone();
        let request = runtime::scope(
            context,
            call_vision_model(&endpoint, "", "test", &[], 0, 80),
        );
        let cancel = async {
            ready_rx.await.unwrap();
            assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 1);
            assert_eq!(observed.extract_active.load(Ordering::SeqCst), 0);
            observed.token.cancel();
        };
        let (result, _) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(request, cancel)
        })
        .await
        .unwrap();
        assert!(result.unwrap_err().to_string().contains("取消"));
        assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 0);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn timeout_is_retried_and_backoff_can_be_cancelled() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            read_request(&mut first).await; // Keep first open past the configured timeout.
            let (mut second, _) = listener.accept().await.unwrap();
            read_request(&mut second).await;
            respond(&mut second, 200, ok_response()).await;
            drop(first);
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "vision".into(),
            timeout_sec: 1,
            ..Default::default()
        };
        let options = VisionRequestOptions {
            max_retries: 1,
            retry_base_delay_ms: 1,
            ..Default::default()
        };
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.content, "OK");
        server.await.unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            respond(&mut socket, 429, json!({ "error": "quota" })).await;
            ready_tx.send(()).unwrap();
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            ..endpoint
        };
        let context = context();
        let observed = context.clone();
        let options = VisionRequestOptions {
            max_retries: 5,
            retry_base_delay_ms: 60_000,
            ..Default::default()
        };
        let request = runtime::scope(
            context,
            call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options),
        );
        let cancel = async {
            ready_rx.await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 0);
            observed.token.cancel();
        };
        let (result, _) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(request, cancel)
        })
        .await
        .unwrap();
        assert!(result.unwrap_err().to_string().contains("取消"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn payload_rejection_degrades_images_and_succeeds_smaller() {
        // A real 2000x2000 noise JPEG so L0/L1 sizes differ measurably.
        let root = std::env::temp_dir().join(format!("videoscan_degrade_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let big = root.join("big.jpg");
        {
            use image::imageops::FilterType;
            let mut rng_state = 0x1234_5678u64;
            let pixels: Vec<u8> = (0..2000 * 2000 * 3)
                .map(|_| {
                    rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (rng_state >> 33) as u8
                })
                .collect();
            let image = image::RgbImage::from_raw(2000, 2000, pixels).unwrap();
            image::DynamicImage::ImageRgb8(image)
                .resize(2000, 2000, FilterType::Nearest)
                .save_with_format(&big, image::ImageFormat::Jpeg)
                .unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let sizes = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
        let observed = sizes.clone();
        let server = tokio::spawn(async move {
            for status in [413u16, 200] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                let length = request
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))
                    .and_then(|line| line.split(':').nth(1))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                observed.lock().unwrap().push(length);
                if status == 200 {
                    respond(&mut socket, 200, ok_response()).await;
                } else {
                    respond(
                        &mut socket,
                        413,
                        json!({"error":{"message":"request entity too large: payload"}}),
                    )
                    .await;
                }
            }
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "vision".into(),
            ..Default::default()
        };
        let options = VisionRequestOptions {
            max_retries: 2,
            retry_base_delay_ms: 1,
            ..Default::default()
        };
        let notices = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let received = notices.clone();
        let result = runtime::retry_scope(
            Arc::new(move |notice| received.lock().unwrap().push(notice.message())),
            call_vision_model_with_options(
                &endpoint,
                "",
                "test",
                &[big.to_string_lossy().into_owned()],
                0,
                95,
                &options,
            ),
        )
        .await
        .unwrap();
        assert_eq!(result.content, "OK");
        server.await.unwrap();
        let sizes = sizes.lock().unwrap();
        assert_eq!(sizes.len(), 2, "413 后应降级重发一次");
        assert!(sizes[0] > sizes[1], "L1 重发体积必须小于 L0: {} vs {}", sizes[0], sizes[1]);
        let notices = notices.lock().unwrap();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("L1")),
            "降级事件必须透明告知用户: {notices:?}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn gateway_disconnect_is_retried_and_recovers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // First connection: read the request then close without any response —
            // a classic multi-hop proxy blip. Second connection succeeds.
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            drop(socket);
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            respond(&mut socket, 200, ok_response()).await;
        });
        let endpoint = ModelEndpoint {
            base_url: format!("http://{address}/v1"),
            model: "vision".into(),
            ..Default::default()
        };
        let options = VisionRequestOptions {
            max_retries: 1,
            retry_base_delay_ms: 1,
            ..Default::default()
        };
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            call_vision_model_with_options(&endpoint, "", "test", &[], 0, 80, &options),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.content, "OK");
        server.await.unwrap();
    }

    #[test]
    fn extract_json_strips_reasoning_blocks_and_repairs_trailing_commas() {
        let think_open = "<think>";
        let think_close = "</think>";
        let raw = format!(
            "{open}先分析一下画面结构{close}
```json
{{\"title\": \"ok\",}}
```",
            open = think_open,
            close = think_close
        );
        let value = extract_json_value(&raw).expect("必须剥离思考块后解析 JSON");
        assert_eq!(value["title"], "ok");
        // Truncated, unclosed reasoning tail drops everything after the opening tag.
        let truncated = format!("{open}让我想想…截断", open = think_open);
        assert!(extract_json_value(&truncated).is_none());
        // Trailing commas inside a bare object are repaired.
        let bare = extract_json_value("结果：{\"overall_summary\": \"hello\",} 结束").unwrap();
        assert_eq!(bare["overall_summary"], "hello");
    }

    #[test]
    fn test_url_normalization() {
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            models_url("https://api.openai.com/v1/chat/completions/"),
            "https://api.openai.com/v1/models"
        );
        for url in [
            "http://localhost:1234/v1",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:1234/v1",
        ] {
            assert!(is_loopback_url(&reqwest::Url::parse(url).unwrap()));
        }
        for url in [
            "https://localhost.example.com/v1",
            "https://127.0.0.1.example.com/v1",
            "https://example.com/localhost",
        ] {
            assert!(!is_loopback_url(&reqwest::Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn routes_are_provider_specific_and_cost_uses_provider_price() {
        let provider = ProviderConfig {
            id: "local".into(),
            name: "local".into(),
            base_url: "http://localhost:1000/v1".into(),
            models: vec!["vision".into()],
            price_per_million_rmb: 8.0,
            ..Default::default()
        };
        let route = StageModelRoute {
            provider_id: "local".into(),
            model: "vision".into(),
            ..Default::default()
        };
        let result = resolve_route(std::slice::from_ref(&provider), &route).unwrap();
        assert_eq!(result.endpoint.base_url, provider.base_url);
        assert_eq!(result.estimate_cost(250_000), 2.0);
        assert!(resolve_route(&[], &route).is_err());
        assert!(resolve_route(
            &[ProviderConfig {
                enabled: false,
                ..provider.clone()
            }],
            &route
        )
        .is_err());
        assert!(resolve_route(
            &[provider],
            &StageModelRoute {
                model: "missing".into(),
                ..route
            }
        )
        .is_err());
    }
}
