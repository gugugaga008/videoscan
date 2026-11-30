//! Video memory chat with persisted history and seekable time citations.
use crate::{
    models::{AppSettings, ChatCitation, ChatMessage},
    store::AppStore,
    vision_client::{call_vision_model_with_options, VisionRequestOptions},
};
use anyhow::{anyhow, bail, Result};

pub fn parse_citations(content: &str) -> Vec<ChatCitation> {
    let mut citations = Vec::new();
    for part in content.split('[').skip(1) {
        let Some((clock, _)) = part.split_once(']') else {
            continue;
        };
        let pieces: Vec<&str> = clock.split(':').collect();
        if pieces.len() != 2 && pieces.len() != 3 {
            continue;
        }
        if pieces
            .iter()
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let nums: Vec<u64> = pieces.iter().filter_map(|p| p.parse().ok()).collect();
        if nums.len() != pieces.len() || nums.iter().skip(1).any(|n| *n >= 60) {
            continue;
        }
        let sec =
            nums.iter()
                .fold(0u64, |sum, n| sum.saturating_mul(60).saturating_add(*n)) as f64;
        if !citations.iter().any(|c: &ChatCitation| c.sec == sec) {
            citations.push(ChatCitation {
                sec,
                label: clock.into(),
            });
        }
    }
    citations
}

pub async fn ask(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    question: &str,
) -> Result<ChatMessage> {
    if question.trim().is_empty() {
        bail!("请输入追问内容");
    }
    let video = store
        .get_video(video_id)?
        .ok_or_else(|| anyhow!("未找到视频"))?;
    if video.overview.is_none() {
        bail!("请先完成视频总览分析");
    }
    let route = store.resolve_route(&settings.model_routing.ask)?;
    let history = store.list_video_chats(video_id)?;
    let mut context = serde_json::json!({"filename":video.filename,"meta":video.meta,"overview":video.overview,"details":video.detail_results,"enriched":video.enriched});
    // Omit frame path inventories and raw model responses from the text payload.
    fn trim(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for k in ["frames", "rawResponse", "renderedPrompt", "contactSheets"] {
                    m.remove(k);
                }
                for x in m.values_mut() {
                    trim(x);
                }
            }
            serde_json::Value::Array(a) => {
                for x in a {
                    trim(x);
                }
            }
            _ => {}
        }
    }
    trim(&mut context);
    let transcript = history
        .iter()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|m| format!("{}: {}", m.role, m.content))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "视频视觉记忆：\n{}\n\n对话历史：\n{}\n\n当前问题：{}",
        serde_json::to_string(&context)?,
        transcript,
        question.trim()
    );
    let images = video
        .extraction
        .as_ref()
        .map(|e| e.contact_sheets.clone())
        .unwrap_or_default();
    let options = VisionRequestOptions {
        headers: route.provider.headers.clone(),
        max_retries: settings.concurrency.max_retries,
        retry_base_delay_ms: settings.concurrency.retry_base_delay_ms,
        provider_key: route.provider.id.clone(),
        request_cooldown_ms: settings.concurrency.request_cooldown_ms,
        request_jitter_ms: settings.concurrency.request_jitter_ms,
        price_per_million_rmb: route.price_per_million_rmb,
    };
    let response=call_vision_model_with_options(&route.endpoint,"你是视频档案助手。仅基于提供的视频视觉记忆和总览图回答；不能确认时明确说明。涉及画面和事件时必须引用 [MM:SS] 时间点，不要猜测不存在的内容。",&prompt,&images,0,90,&options).await?;
    let now = chrono::Utc::now().to_rfc3339();
    let user = ChatMessage {
        id: uuid::Uuid::new_v4().to_string(),
        video_id: video_id.into(),
        role: "user".into(),
        content: question.trim().into(),
        reasoning_content: String::new(),
        citations: Vec::new(),
        created_at: now.clone(),
    };
    let answer = ChatMessage {
        id: uuid::Uuid::new_v4().to_string(),
        video_id: video_id.into(),
        role: "assistant".into(),
        reasoning_content: response.reasoning_content,
        citations: parse_citations(&response.content),
        content: response.content,
        created_at: now,
    };
    store.save_chat_message(&user)?;
    store.save_chat_message(&answer)?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timestamps_are_deduplicated_and_validated() {
        let c = parse_citations("在 [01:23] 出现，见 [01:23]，[01:02:03]；忽略 [abc] [00:99]");
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].sec, 83.0);
        assert_eq!(c[1].sec, 3723.0);
    }
}
