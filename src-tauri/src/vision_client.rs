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

#[derive(Clone)]
struct StreamCallback {
    on_chunk: Arc<dyn Fn(&str) + Send + Sync>,
    delivered: Arc<AtomicBool>,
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
                on_chunk: Arc::new(on_chunk),
                delivered: Arc::new(AtomicBool::new(false)),
            },
            call_vision_model_with_options(endpoint, system, user, &[], 0, 90, options),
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
            if let Some(text) = value
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                content.push_str(text);
                if let Some(cb) = &callback {
                    cb.delivered.store(true, Ordering::SeqCst);
                    (cb.on_chunk)(text);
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
    // Missing completion marker must not turn a truncated response into a completed stage.
    if !done {
        return Ok(json!({"error":"流式响应在完成前中断","usage":usage}).to_string());
    }
    Ok(
        json!({"model":model,"choices":[{"message":{"content":content}}],"usage":usage})
            .to_string(),
    )
}

#[derive(Debug, Clone)]
pub struct VisionCallResult {
    pub content: String,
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
    pub price_per_million_rmb: f64,
}

impl Default for VisionRequestOptions {
    fn default() -> Self {
        Self {
            headers: BTreeMap::new(),
            max_retries: 3,
            retry_base_delay_ms: 1000,
            price_per_million_rmb: 0.0,
        }
    }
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

fn redact_request_text(text: &str, api_key: &str, options: &VisionRequestOptions) -> String {
    let values = std::iter::once(api_key.to_owned())
        .chain(options.headers.values().cloned())
        .collect::<Vec<_>>();
    crate::diagnostics::sanitize_with_values(text, &values)
}
async fn request_json(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: Option<&Value>,
    options: &VisionRequestOptions,
) -> Result<Value> {
    request_json_inner(client, url, api_key, body, options)
        .await
        .map_err(|cause| {
            if runtime::is_graceful_pause(&cause) {
                cause
            } else {
                anyhow!(redact_request_text(&format!("{cause:#}"), api_key, options))
            }
        })
}
async fn request_json_inner(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: Option<&Value>,
    options: &VisionRequestOptions,
) -> Result<Value> {
    validate_credentials(url, api_key, &options.headers)?;
    let headers = request_headers(api_key, &options.headers)?;
    let token = runtime::token();
    let retries = options.max_retries.min(5);
    for attempt in 0..=retries {
        runtime::check_phase()?;
        let mut retry_after = None;
        let mut http_status = None;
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
                        redact_request_text(&text, api_key, options)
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
                let reason = match status.as_u16() {
                    401 => "API Key 无效或已过期 (HTTP 401)".to_string(),
                    403 => "API Key 无权限访问此模型 (HTTP 403)".to_string(),
                    404 => {
                        "模型名称或接口路径不存在 (HTTP 404)，请检查模型 ID 与 Base URL".to_string()
                    }
                    429 => "模型接口触发限流 (HTTP 429 Too Many Requests)".to_string(),
                    _ => format!("模型接口返回 HTTP {}", status.as_u16()),
                };
                let error = anyhow!(
                    "{reason}：{}",
                    redact_request_text(&text, api_key, options)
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
                // A timeout can occur while receiving headers or the body. Authentication,
                // invalid headers and normal connection errors do not get replayed.
                let partial = STREAM_CALLBACK
                    .try_with(|cb| cb.delivered.load(Ordering::SeqCst))
                    .unwrap_or(false);
                if !error.is_timeout() || partial {
                    return Err(error).context("请求模型接口失败");
                }
                anyhow::Error::new(error).context("请求模型接口超时")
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
            reason: redact_request_text(&format!("{error:#}"), api_key, options),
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
    let image_paths = image_paths.to_vec();
    let token = runtime::token();
    let worker_token = token.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        image_paths
            .iter()
            .map(|path| {
                if worker_token.is_cancelled() {
                    return Err(anyhow!("任务已取消"));
                }
                encode_image_data_url(Path::new(path), resize_max_width, jpeg_quality)
            })
            .collect::<Result<Vec<_>>>()
    });
    let images = tokio::select! {
        biased;
        _ = token.cancelled() => return Err(anyhow!("任务已取消")),
        result = encoded => result.context("编码图片任务失败")??,
    };
    let detail_mode = match endpoint.image_detail.as_str() {
        "low" => "low",
        "auto" => "auto",
        _ => "high",
    };
    let mut content_parts = vec![json!({ "type": "text", "text": user_prompt })];
    for data_url in images {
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
    )
    .await?;
    let content = parsed
        .pointer("/choices/0/message/content")
        .ok_or_else(|| anyhow!("模型返回中缺少 choices[0].message.content"))?;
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
        return Err(anyhow!("模型返回空文本，未保存为已完成结果"));
    }
    let usage = response_usage(&parsed);
    let total_tokens = usage.total_tokens;
    Ok(VisionCallResult {
        content,
        usage,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        model_used: parsed
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(endpoint.model.trim())
            .into(),
        estimated_cost_rmb: total_tokens as f64 * options.price_per_million_rmb.max(0.0)
            / 1_000_000.0,
    })
}

pub async fn fetch_provider_models(provider: &ProviderConfig) -> Result<Vec<String>> {
    let client = client_for(&provider.base_url, provider.timeout_sec)?;
    let options = VisionRequestOptions {
        headers: provider.headers.clone(),
        ..Default::default()
    };
    let response = request_json(
        &client,
        &models_url(&provider.base_url),
        &provider.api_key,
        None,
        &options,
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

/// Extract a JSON object from a raw or fenced model reply.
pub fn extract_json_value(text: &str) -> Option<Value> {
    let trimmed = text.trim();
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

    #[test]
    fn test_extract_json_fenced() {
        let raw = "好的，结果如下：\n```json\n{\"title\": \"测试\", \"tags\": [\"a\"]}\n```\n希望有帮助。";
        assert_eq!(extract_json_value(raw).unwrap()["title"], "测试");
    }

    #[test]
    fn test_extract_json_raw() {
        assert_eq!(
            extract_json_value("Result: {\"overall_summary\": \"hello\"} end").unwrap()
                ["overall_summary"],
            "hello"
        );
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
