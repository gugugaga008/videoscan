//! Video memory chat: streaming reasoning, persisted history, cancellable generation.
use crate::{
    models::{AppSettings, ChatCitation, ChatMessage},
    store::AppStore,
    vision_client::{
        call_vision_model_streaming, split_reasoning, StreamDelta, VisionRequestOptions,
    },
};
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskStreamEvent {
    pub request_id: String,
    pub video_id: String,
    /// "preparing" | "thinking" | "answering" | "done" | "error" | "cancelled"
    pub phase: String,
    pub status_text: String,
    pub reasoning_delta: Option<String>,
    pub content_delta: Option<String>,
    pub message: Option<ChatMessage>,
    pub error: Option<String>,
}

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

fn ask_options(settings: &AppSettings, route: &crate::models::ResolvedModelRoute) -> VisionRequestOptions {
    VisionRequestOptions {
        headers: route.provider.headers.clone(),
        max_retries: settings.concurrency.max_retries,
        retry_base_delay_ms: settings.concurrency.retry_base_delay_ms,
        provider_key: route.provider.id.clone(),
        request_cooldown_ms: settings.concurrency.request_cooldown_ms,
        request_jitter_ms: settings.concurrency.request_jitter_ms,
        price_per_million_rmb: route.price_per_million_rmb,
    }
}

/// Evenly thin a sheet list down to at most `max` entries for ask requests.
fn thin_sheets(images: Vec<String>, max: usize) -> Vec<String> {
    if images.len() <= max {
        return images;
    }
    let count = images.len();
    (0..max)
        .map(|index| index * count / max)
        .filter(|index| *index < count)
        .map(|index| images[index].clone())
        .collect()
}

/// Legacy non-streaming entry point (kept for the E2E pipeline test).
pub async fn ask(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    question: &str,
) -> Result<ChatMessage> {
    ask_streaming(
        store,
        settings,
        video_id,
        question,
        "internal",
        CancellationToken::new(),
        |_| {},
    )
    .await
}

/// Streaming ask: emits preparing → thinking → answering → done/cancelled/error
/// events through `on_event`, persists both turns (including partial answers when
/// cancelled mid-generation), and never blocks the UI on a 30-second think.
pub async fn ask_streaming<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    question: &str,
    request_id: &str,
    token: CancellationToken,
    on_event: F,
) -> Result<ChatMessage>
where
    F: Fn(AskStreamEvent) + Send + Sync + Clone + 'static,
{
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
    // Ask images travel lightly: capped at four evenly spaced sheets, always
    // re-encoded to 1600px/Q80, still guarded by the adaptive degrade ladder.
    let images = thin_sheets(
        video
            .extraction
            .as_ref()
            .map(|e| e.contact_sheets.clone())
            .unwrap_or_default(),
        4,
    );
    let detail_count = video.detail_results.len();
    on_event(AskStreamEvent {
        request_id: request_id.into(),
        video_id: video_id.into(),
        phase: "preparing".into(),
        status_text: format!(
            "已加载视频总览、{detail_count} 段高清细节与 {} 张总览图，正在连接模型…",
            images.len()
        ),
        reasoning_delta: None,
        content_delta: None,
        message: None,
        error: None,
    });

    let event_sink = on_event.clone();
    let request_id_owned = request_id.to_string();
    let video_id_owned = video_id.to_string();
    let accumulated: std::sync::Arc<std::sync::Mutex<(String, String)>> =
        std::sync::Arc::new(std::sync::Mutex::new((String::new(), String::new())));
    let observe = accumulated.clone();
    let response = call_vision_model_streaming(
        &route.endpoint,
        "你是视频档案助手。仅基于提供的视频视觉记忆和总览图回答；不能确认时明确说明。涉及画面和事件时必须引用 [MM:SS] 时间点，不要猜测不存在的内容。",
        &prompt,
        &images,
        1600,
        80,
        &ask_options(settings, &route),
        move |delta| {
            let mut sink = observe.lock().unwrap_or_else(|e| e.into_inner());
            match delta {
                StreamDelta::Reasoning(text) => {
                    sink.0.push_str(text);
                    drop(sink);
                    event_sink(AskStreamEvent {
                        request_id: request_id_owned.clone(),
                        video_id: video_id_owned.clone(),
                        phase: "thinking".into(),
                        status_text: "深度思考中…".into(),
                        reasoning_delta: Some(text.to_owned()),
                        content_delta: None,
                        message: None,
                        error: None,
                    });
                }
                StreamDelta::Content(text) => {
                    sink.1.push_str(text);
                    drop(sink);
                    event_sink(AskStreamEvent {
                        request_id: request_id_owned.clone(),
                        video_id: video_id_owned.clone(),
                        phase: "answering".into(),
                        status_text: "正在组织回答…".into(),
                        reasoning_delta: None,
                        content_delta: Some(text.to_owned()),
                        message: None,
                        error: None,
                    });
                }
            }
        },
    )
    .await;

    let (mut content, mut reasoning) = match response {
        Ok(response) => (response.content, response.reasoning_content),
        Err(error) => {
            if token.is_cancelled() {
                let (partial_reasoning, partial_content) = {
                    let sink = accumulated.lock().unwrap_or_else(|e| e.into_inner());
                    (sink.0.clone(), sink.1.clone())
                };
                return finish_cancelled(
                    store,
                    video_id,
                    question,
                    request_id,
                    &partial_reasoning,
                    &partial_content,
                    on_event,
                );
            }
            on_event(AskStreamEvent {
                request_id: request_id.into(),
                video_id: video_id.into(),
                phase: "error".into(),
                status_text: "请求失败".into(),
                reasoning_delta: None,
                content_delta: None,
                message: None,
                error: Some(format!("{error:#}")),
            });
            return Err(error);
        }
    };
    if token.is_cancelled() {
        let (partial_reasoning, partial_content) = {
            let sink = accumulated.lock().unwrap_or_else(|e| e.into_inner());
            (sink.0.clone(), sink.1.clone())
        };
        return finish_cancelled(
            store,
            video_id,
            question,
            request_id,
            &partial_reasoning,
            &partial_content,
            on_event,
        );
    }
    // Non-streaming models may inline <think> blocks in content: split them out.
    if content.contains("think>") || content.contains("reasoning>") {
        let (inline_reasoning, remaining) = split_reasoning(&content);
        if reasoning.is_empty() && !inline_reasoning.is_empty() {
            reasoning = inline_reasoning;
        }
        content = remaining;
    }
    if content.trim().is_empty() {
        on_event(AskStreamEvent {
            request_id: request_id.into(),
            video_id: video_id.into(),
            phase: "error".into(),
            status_text: "模型返回空内容".into(),
            reasoning_delta: None,
            content_delta: None,
            message: None,
            error: Some("模型返回空文本".into()),
        });
        bail!("模型返回空文本，未保存为已完成结果");
    }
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
        reasoning_content: reasoning.clone(),
        citations: parse_citations(&content),
        content,
        created_at: now,
    };
    store.save_chat_message(&user)?;
    store.save_chat_message(&answer)?;
    on_event(AskStreamEvent {
        request_id: request_id.into(),
        video_id: video_id.into(),
        phase: "done".into(),
        status_text: "回答完成".into(),
        reasoning_delta: None,
        content_delta: None,
        message: Some(answer.clone()),
        error: None,
    });
    Ok(answer)
}

/// A cancelled generation keeps what was already written: the partial answer is
/// persisted so the history view and the live bubble agree on what survived.
fn finish_cancelled<F>(
    store: &AppStore,
    video_id: &str,
    question: &str,
    request_id: &str,
    partial_reasoning: &str,
    partial_content: &str,
    on_event: F,
) -> Result<ChatMessage>
where
    F: Fn(AskStreamEvent) + Send + Sync + Clone + 'static,
{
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
    let (reasoning, content) = if partial_content.trim().is_empty() {
        (partial_reasoning.to_owned(), String::new())
    } else {
        (partial_reasoning.to_owned(), partial_content.to_owned())
    };
    let answer = ChatMessage {
        id: uuid::Uuid::new_v4().to_string(),
        video_id: video_id.into(),
        role: "assistant".into(),
        reasoning_content: reasoning,
        citations: parse_citations(&content),
        content,
        created_at: now,
    };
    store.save_chat_message(&user)?;
    if !answer.content.trim().is_empty() || !answer.reasoning_content.trim().is_empty() {
        store.save_chat_message(&answer)?;
    }
    on_event(AskStreamEvent {
        request_id: request_id.into(),
        video_id: video_id.into(),
        phase: "cancelled".into(),
        status_text: "已停止生成".into(),
        reasoning_delta: None,
        content_delta: None,
        message: Some(answer.clone()),
        error: None,
    });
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

    #[tokio::test]
    async fn ask_streams_reasoning_events_and_persists_both_turns() {
        use crate::models::{AppSettings, ProviderConfig, VideoRecord, VideoMeta};
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        async fn read_request(socket: &mut TcpStream) -> String {
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let count = socket.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = buffer
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                {
                    let headers = String::from_utf8_lossy(&buffer[..end]);
                    let length = headers
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if buffer.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            String::from_utf8(buffer).unwrap()
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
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
                serde_json::json!({"model":"ask-v1","choices":[{"delta":{"reasoning_content":"正在检索画面记忆"}}]}),
                serde_json::json!({"choices":[{"delta":{"content":"计时器出现在 [00:04]。"}}]}),
                serde_json::json!({"choices":[{"delta":{"content":"完毕"},"finish_reason":"stop"}]}),
                serde_json::json!({"usage":{"prompt_tokens":7,"completion_tokens":9,"total_tokens":16},"choices":[]}),
                serde_json::json!({"choices":[]})
            );
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
        });

        let root = std::env::temp_dir().join(format!("videoscan-ask-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = AppStore::open(&root).unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "ask".into(),
                name: "Ask Provider".into(),
                base_url: format!("http://{address}/v1"),
                api_key: "test-key".into(),
                models: vec!["ask-v1".into()],
                ..Default::default()
            })
            .unwrap();
        let mut settings = AppSettings::default();
        settings.model_routing.ask.provider_id = "ask".into();
        settings.model_routing.ask.model = "ask-v1".into();
        let record: VideoRecord = serde_json::from_value(serde_json::json!({
            "id": "ask-video", "filePath": root.join("source.mp4").to_string_lossy(),
            "filename": "source.mp4", "outputDir": root.join("out").to_string_lossy(),
            "projectId": "default", "sourceFolder": root.to_string_lossy(), "edgeHash": "",
            "coverPath": "", "starred": false, "manualTags": [], "exportedClips": [],
            "status": "overview_done", "errorMessage": null,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
            "meta": {"codec":"h264","pixFmt":"yuv420p","audioCodec":"aac","profile":"High","width":320,"height":180,"fps":12.0,"duration":8.0,"sizeMb":1.0},
            "overview": {"renderedPrompt":"","renderedSystemPrompt":"","estimatedCostRmb":0.0,
                "title":"t","overallSummary":"s","tags":[],"timeline":[],"highlights":[],
                "detailSegments":[],"rawResponse":"","modelUsed":"m",
                "usage":{"promptTokens":0,"completionTokens":0,"totalTokens":0},"elapsedMs":0},
            "extraction": {"outputDir": root.join("out").to_string_lossy(), "budget": 8, "mode": "fast",
                "sampleFps": 2.0, "binSec": 2.0, "bins": [], "frames": [], "contactSheets": [],
                "sheetQuality": 88, "hotBins": 0, "coldBins": 0, "candidates": 0, "elapsedMs": 0,
                "rejectedFrames": [], "coverPath": ""},
            "detailResults": [], "enriched": null
        }))
        .unwrap();
        store.upsert_video(&record).unwrap();

        let events = Arc::new(Mutex::new(Vec::<AskStreamEvent>::new()));
        let observed = events.clone();
        let answer = ask_streaming(
            &store,
            &settings,
            "ask-video",
            "画面里有什么？",
            "req-1",
            tokio_util::sync::CancellationToken::new(),
            move |event| observed.lock().unwrap().push(event),
        )
        .await
        .unwrap();
        server.await.unwrap();
        assert_eq!(answer.content, "计时器出现在 [00:04]。完毕");
        assert_eq!(answer.reasoning_content, "正在检索画面记忆");
        assert_eq!(answer.citations.len(), 1);
        let chats = store.list_video_chats("ask-video").unwrap();
        assert_eq!(chats.len(), 2);
        assert_eq!(chats[0].role, "user");
        assert_eq!(chats[1].id, answer.id);
        assert_eq!(chats[1].reasoning_content, "正在检索画面记忆");
        let events = events.lock().unwrap();
        let phases: Vec<&str> = events.iter().map(|event| event.phase.as_str()).collect();
        assert_eq!(phases.first(), Some(&"preparing"));
        assert_eq!(phases.last(), Some(&"done"));
        assert_eq!(phases.iter().filter(|phase| **phase == "thinking").count(), 1);
        assert!(phases.iter().filter(|phase| **phase == "answering").count() >= 1);
        assert!(events
            .iter()
            .any(|event| event.reasoning_delta.as_deref() == Some("正在检索画面记忆")));
        assert!(events
            .iter()
            .any(|event| event.content_delta.as_deref().is_some()));
        drop(events);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sheets_are_evenly_thinned() {
        assert_eq!(thin_sheets(vec!["a".into()], 4).len(), 1);
        let thinned = thin_sheets(
            (0..9).map(|i| i.to_string()).collect::<Vec<_>>(),
            4,
        );
        assert_eq!(thinned, vec!["0", "2", "4", "6"]);
        assert_eq!(thin_sheets((0..2).map(|i| i.to_string()).collect::<Vec<_>>(), 4).len(), 2);
    }
}
