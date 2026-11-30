//! OpenAI-compatible Vision LLM client supporting cloud & local endpoints
//! (OpenAI, OpenRouter, DashScope/Qwen-VL, SiliconFlow, Ollama, custom).

use crate::models::{ModelEndpoint, TokenUsage};
use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct VisionCallResult {
    pub content: String,
    pub usage: TokenUsage,
    pub elapsed_ms: u64,
    pub model_used: String,
}

fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{}/chat/completions", trimmed)
    }
}

fn encode_image_data_url(path: &Path, max_width: u32, jpeg_quality: u8) -> Result<String> {
    if max_width == 0 {
        let bytes = fs::read(path)
            .with_context(|| format!("读取图片失败: {}", path.display()))?;
        let mime = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => "image/png",
            Some("webp") => "image/webp",
            _ => "image/jpeg",
        };
        return Ok(format!("data:{};base64,{}", mime, BASE64.encode(bytes)));
    }

    let img = image::open(path)
        .with_context(|| format!("解码图片失败: {}", path.display()))?;
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    let final_img = if w > max_width {
        let nh = ((h as f64 * max_width as f64 / w as f64) as u32).max(1);
        image::imageops::resize(&rgb, max_width, nh, FilterType::Lanczos3)
    } else {
        rgb
    };
    let mut buf = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut buf, jpeg_quality.clamp(40, 100));
    enc.encode_image(&final_img)?;
    Ok(format!("data:image/jpeg;base64,{}", BASE64.encode(buf)))
}

pub async fn call_vision_model(
    endpoint: &ModelEndpoint,
    system_prompt: &str,
    user_prompt: &str,
    image_paths: &[String],
    resize_max_width: u32,
    jpeg_quality: u8,
) -> Result<VisionCallResult> {
    if endpoint.base_url.trim().is_empty() {
        return Err(anyhow!("请先在设置中填写视觉模型的 API Base URL"));
    }
    if endpoint.model.trim().is_empty() {
        return Err(anyhow!("请先在设置中填写视觉模型名称 (model)"));
    }

    let t0 = Instant::now();
    let url = chat_completions_url(&endpoint.base_url);

    let mut content_parts: Vec<Value> = Vec::with_capacity(image_paths.len() + 1);
    content_parts.push(json!({
        "type": "text",
        "text": user_prompt
    }));

    let detail_mode = match endpoint.image_detail.as_str() {
        "low" => "low",
        "auto" => "auto",
        _ => "high",
    };

    for img_path in image_paths {
        let data_url = encode_image_data_url(Path::new(img_path), resize_max_width, jpeg_quality)?;
        content_parts.push(json!({
            "type": "image_url",
            "image_url": {
                "url": data_url,
                "detail": detail_mode
            }
        }));
    }

    let mut messages = Vec::new();
    if !system_prompt.trim().is_empty() {
        messages.push(json!({
            "role": "system",
            "content": system_prompt
        }));
    }
    messages.push(json!({
        "role": "user",
        "content": content_parts
    }));

    let body = json!({
        "model": endpoint.model.trim(),
        "messages": messages,
        "temperature": endpoint.temperature,
        "max_tokens": endpoint.max_tokens,
    });

    let mut client_builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(endpoint.timeout_sec.clamp(20, 600)));
    if url.contains("://127.0.0.1") || url.contains("://localhost") {
        client_builder = client_builder.no_proxy();
    }
    let client = client_builder.build()?;

    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .json(&body);

    if !endpoint.api_key.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", endpoint.api_key.trim()));
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("请求视觉模型接口失败 ({})", url))?;

    let status = resp.status();
    let raw_text = resp.text().await.unwrap_or_default();

    if !status.is_success() {
        let snippet: String = raw_text.chars().take(600).collect();
        return Err(anyhow!("模型接口返回 HTTP {}：{}", status.as_u16(), snippet));
    }

    let parsed: Value = serde_json::from_str(&raw_text)
        .with_context(|| format!("解析模型返回 JSON 失败: {}", &raw_text.chars().take(300).collect::<String>()))?;

    let message_content = parsed
        .pointer("/choices/0/message/content")
        .ok_or_else(|| anyhow!("模型返回中缺少 choices[0].message.content"))?;

    let content_text = if let Some(s) = message_content.as_str() {
        s.to_string()
    } else if let Some(arr) = message_content.as_array() {
        arr.iter()
            .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        message_content.to_string()
    };

    let usage = TokenUsage {
        prompt_tokens: parsed
            .pointer("/usage/prompt_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        completion_tokens: parsed
            .pointer("/usage/completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        total_tokens: parsed
            .pointer("/usage/total_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    };

    let model_used = parsed
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(endpoint.model.trim())
        .to_string();

    Ok(VisionCallResult {
        content: content_text,
        usage,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        model_used,
    })
}

pub async fn test_model_endpoint(endpoint: &ModelEndpoint) -> Result<String> {
    let mut probe_ep = endpoint.clone();
    probe_ep.max_tokens = 32;
    probe_ep.timeout_sec = 30;
    let res = call_vision_model(
        &probe_ep,
        "You are a connectivity test.",
        "Reply with OK only.",
        &[],
        0,
        85,
    )
    .await?;
    Ok(format!(
        "连接成功 · 模型 {} · 延迟 {}ms · 回复: {}",
        res.model_used,
        res.elapsed_ms,
        res.content.trim().chars().take(40).collect::<String>()
    ))
}

/// Robustly extract a JSON object from an LLM response (handles ```json fences or raw braces).
pub fn extract_json_value(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Some(v);
        }
    }

    // Check ```json ... ``` or ``` ... ```
    if let Some(start_fence) = trimmed.find("```") {
        let rest = &trimmed[start_fence + 3..];
        let body_start = rest.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &rest[body_start..];
        if let Some(end_fence) = body.rfind("```") {
            let candidate = body[..end_fence].trim();
            if let Ok(v) = serde_json::from_str::<Value>(candidate) {
                if v.is_object() {
                    return Some(v);
                }
            }
        }
    }

    // Fallback: slice from first '{' to last '}'
    if let (Some(first), Some(last)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if last > first {
            let candidate = &trimmed[first..=last];
            if let Ok(v) = serde_json::from_str::<Value>(candidate) {
                if v.is_object() {
                    return Some(v);
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_json_fenced() {
        let raw = "好的，结果如下：\n```json\n{\"title\": \"测试\", \"tags\": [\"a\"]}\n```\n希望有帮助。";
        let v = extract_json_value(raw).unwrap();
        assert_eq!(v["title"], "测试");
    }

    #[test]
    fn test_extract_json_raw() {
        let raw = "Result: {\"overall_summary\": \"hello\"} end";
        let v = extract_json_value(raw).unwrap();
        assert_eq!(v["overall_summary"], "hello");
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
    }
}
