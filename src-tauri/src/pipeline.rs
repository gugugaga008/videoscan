//! Coarse-to-fine pipeline with independent local/HTTP permits and incremental checkpoints.

use crate::frame_picker::{
    extract_detail_segment_frames, fmt_clock, resolve_binary, run_overview_extraction,
    with_cancellation_token, with_frame_preview,
};
use crate::models::{
    AppSettings, DetailSegment, EnrichedResult, ExtractionResult, FrameItem, HighlightItem,
    ModelEndpoint, OverviewResult, PipelineProgressEvent, ProviderConfig, ResolvedModelRoute,
    SegmentDetailResult, TimelineEvent, TokenUsage, VideoRecord,
};
use crate::runtime;
use crate::store::{render_markdown_report, AppStore};
use crate::vision_client::{
    call_vision_model_with_options, extract_json_value, VisionRequestOptions,
};
use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use uuid::Uuid;

fn preview_thumbnail(path: &str) -> Result<String> {
    let image = image::open(path).with_context(|| format!("读取抽帧缩略图失败: {path}"))?;
    let small = image.thumbnail(160, 90).to_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 60).encode_image(&small)?;
    Ok(format!("data:image/jpeg;base64,{}", BASE64.encode(bytes)))
}

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

fn emit_event<F>(
    callback: &F,
    video_id: &str,
    stage: &str,
    progress: f32,
    message: &str,
    level: &str,
    preview: Option<&str>,
    segment: Option<&DetailSegment>,
    chunk: Option<&str>,
) where
    F: Fn(PipelineProgressEvent) + Send + Sync,
{
    callback(PipelineProgressEvent {
        video_id: video_id.into(),
        stage: stage.into(),
        progress: progress.clamp(0.0, 1.0),
        message: message.into(),
        level: level.into(),
        timestamp: now_iso(),
        task_id: String::new(),
        preview_frame_path: preview.map(str::to_string),
        active_segment: segment.cloned(),
        stream_chunk: chunk.map(str::to_string),
    });
}

fn emit_progress<F>(
    callback: &F,
    video_id: &str,
    stage: &str,
    progress: f32,
    message: &str,
    level: &str,
) where
    F: Fn(PipelineProgressEvent) + Send + Sync,
{
    emit_event(
        callback, video_id, stage, progress, message, level, None, None, None,
    );
}

fn render_template(template: &str, vars: &[(&str, String)]) -> String {
    // Only substitute placeholders present in the template. Text supplied by the video/model
    // is not recursively interpreted as a second template.
    let mut output = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        output.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        let Some(end) = tail.find("}}") else {
            output.push_str(&rest[start..]);
            return output;
        };
        let name = &tail[..end];
        if let Some((_, value)) = vars.iter().find(|(key, _)| *key == name) {
            output.push_str(value);
        } else {
            output.push_str(&rest[start..start + end + 4]);
        }
        rest = &tail[end + 2..];
    }
    output.push_str(rest);
    output
}

fn json_str(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .into()
}

fn json_f64(value: &Value, key: &str) -> f64 {
    let Some(value) = value.get(key) else {
        return 0.0;
    };
    if let Some(number) = value.as_f64().filter(|number| number.is_finite()) {
        return number;
    }
    if let Some(text) = value.as_str() {
        if let Ok(number) = text.trim().trim_end_matches('s').parse::<f64>() {
            return if number.is_finite() { number } else { 0.0 };
        }
        let parts = text
            .split(':')
            .map(|part| part.trim().parse::<f64>())
            .collect::<std::result::Result<Vec<_>, _>>();
        if let Ok(parts) = parts {
            if parts.iter().all(|number| number.is_finite()) {
                if parts.len() == 2 {
                    return parts[0] * 60.0 + parts[1];
                }
                if parts.len() == 3 {
                    return parts[0] * 3600.0 + parts[1] * 60.0 + parts[2];
                }
            }
        }
    }
    0.0
}

fn json_string_vec(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_overview_json(
    raw: &str,
    duration: f64,
    filename: &str,
    model_used: String,
    usage: TokenUsage,
    elapsed_ms: u64,
) -> OverviewResult {
    let value = extract_json_value(raw).unwrap_or_else(|| json!({}));
    let title = json_str(&value, "title");
    let summary = json_str(&value, "overall_summary");
    let entries = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let range = |item: &Value| {
        let dur = duration.max(0.0);
        // floor + double clamp guarantees 0.0 <= start <= end <= duration even
        // when the model replies with 25.98/26.0 for a 25.96 s video (V12-02).
        let start = ((json_f64(item, "start_sec").clamp(0.0, dur) * 10.0).floor() / 10.0).clamp(0.0, dur);
        let end =
            ((json_f64(item, "end_sec").clamp(start, dur) * 10.0).floor() / 10.0).clamp(start, dur);
        (start, end)
    };
    let timeline = entries("timeline")
        .iter()
        .filter_map(|item| {
            let summary = json_str(item, "summary");
            if summary.is_empty() {
                return None;
            }
            let (start_sec, end_sec) = range(item);
            Some(TimelineEvent {
                start_sec,
                end_sec,
                summary,
            })
        })
        .collect();
    let highlights = entries("highlights")
        .iter()
        .filter_map(|item| {
            let title = json_str(item, "title");
            let reason = json_str(item, "reason");
            if title.is_empty() && reason.is_empty() {
                return None;
            }
            let (start_sec, end_sec) = range(item);
            Some(HighlightItem {
                start_sec,
                end_sec,
                title: if title.is_empty() {
                    "精彩瞬间".into()
                } else {
                    title
                },
                reason,
            })
        })
        .collect();
    let mut detail_segments: Vec<_> = entries("detail_segments")
        .iter()
        .filter_map(|item| {
            let (start_sec, mut end_sec) = range(item);
            if end_sec <= start_sec {
                end_sec = (start_sec + 4.0).min(duration);
            }
            if end_sec <= start_sec {
                return None;
            }
            let label = json_str(item, "label");
            let reason = json_str(item, "reason");
            let priority = json_str(item, "priority").to_ascii_lowercase();
            Some(DetailSegment {
                id: Uuid::new_v4().to_string(),
                start_sec,
                end_sec,
                label: if label.is_empty() {
                    format!("细节片段 {}~{}", fmt_clock(start_sec), fmt_clock(end_sec))
                } else {
                    label
                },
                reason: if reason.is_empty() {
                    "模型标记为细节密集片段".into()
                } else {
                    reason
                },
                priority: if matches!(priority.as_str(), "high" | "medium" | "low") {
                    priority
                } else {
                    "high".into()
                },
                enabled: true,
            })
        })
        .collect();
    detail_segments.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    OverviewResult {
        rendered_prompt: String::new(),
        rendered_system_prompt: String::new(),
        estimated_cost_rmb: 0.0,
        title: if title.is_empty() {
            filename.into()
        } else {
            title
        },
        overall_summary: if summary.is_empty() {
            raw.trim().into()
        } else {
            summary
        },
        tags: json_string_vec(&value, "tags"),
        timeline,
        highlights,
        detail_segments,
        raw_response: raw.into(),
        model_used,
        usage,
        elapsed_ms,
    }
}

fn image_valid(path: &str) -> bool {
    crate::frame_picker::check_cancelled().is_ok()
        && !path.is_empty()
        && image::open(path)
            .map(|image| image.width() > 0 && image.height() > 0)
            .unwrap_or(false)
}

/// A record alone is not a checkpoint: all referenced image artifacts must still decode.
pub fn extraction_artifacts_valid(record: &VideoRecord) -> bool {
    let Some(meta) = &record.meta else {
        return false;
    };
    let Some(extraction) = &record.extraction else {
        return false;
    };
    meta.duration.is_finite()
        && meta.duration > 0.0
        && meta.width > 0
        && meta.height > 0
        && !extraction.frames.is_empty()
        && extraction
            .frames
            .iter()
            .all(|frame| image_valid(&frame.path))
        && !extraction.contact_sheets.is_empty()
        && extraction
            .contact_sheets
            .iter()
            .all(|path| image_valid(path))
        && image_valid(&extraction.cover_path)
        && extraction.rejected_frames.len() <= 12
        && extraction
            .rejected_frames
            .iter()
            .all(|frame| !frame.note.is_empty() && image_valid(&frame.path))
        && fs::read(Path::new(&extraction.output_dir).join("selected.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ExtractionResult>(&bytes).ok())
            .map(|saved| {
                saved.frames.len() == extraction.frames.len()
                    && saved.contact_sheets == extraction.contact_sheets
            })
            .unwrap_or(false)
}

pub fn overview_result_valid(record: &VideoRecord) -> bool {
    record
        .overview
        .as_ref()
        .map(|overview| {
            !overview.overall_summary.trim().is_empty() && !overview.raw_response.trim().is_empty()
        })
        .unwrap_or(false)
}

fn detail_artifacts_valid(
    detail: &SegmentDetailResult,
    segment: &DetailSegment,
    settings: &AppSettings,
    duration: f64,
) -> bool {
    detail.segment_id == segment.id
        && (detail.start_sec - segment.start_sec).abs() < 0.01
        && (detail.end_sec - segment.end_sec).abs() < 0.01
        && detail.label == segment.label
        && detail.reason == segment.reason
        && (detail.padded_start_sec
            - (segment.start_sec - settings.detail_extraction.padding_sec).max(0.0))
        .abs()
            < 0.11
        && (detail.padded_end_sec
            - (segment.end_sec + settings.detail_extraction.padding_sec).min(duration))
        .abs()
            < 0.11
        && !detail.detailed_description.trim().is_empty()
        && !detail.raw_response.trim().is_empty()
        && !detail.frames.is_empty()
        && detail.frames.iter().all(|frame| image_valid(&frame.path))
        && !detail.contact_sheets.is_empty()
        && detail.contact_sheets.iter().all(|path| image_valid(path))
}

fn stage_model(
    store: &AppStore,
    settings: &AppSettings,
    stage: &str,
) -> Result<ResolvedModelRoute> {
    // Scope wins at every stage, including resumed detail and text-only merge. Never
    // re-resolve a scheduler task through the user's mutable global routing settings.
    if let Some(routing) = runtime::routing_override() {
        let route = match stage {
            "overview" => &routing.overview,
            "detail" => &routing.detail,
            "merge" => &routing.merge,
            "ask" => &routing.ask,
            _ => return Err(anyhow!("未知模型阶段: {stage}")),
        };
        return store.resolve_route(route);
    }
    let providers = store.list_providers()?;
    if !providers.is_empty() {
        let route = match stage {
            "overview" => &settings.model_routing.overview,
            "detail" => &settings.model_routing.detail,
            "merge" => &settings.model_routing.merge,
            "ask" => &settings.model_routing.ask,
            _ => return Err(anyhow!("未知模型阶段: {stage}")),
        };
        return store.resolve_route(route);
    }
    // Preserve readable/runnable pre-v1 settings until the first provider is configured.
    let endpoint: ModelEndpoint = if stage != "overview" && settings.use_separate_detail_model {
        settings.detail_model.clone()
    } else {
        settings.overview_model.clone()
    };
    let provider = ProviderConfig {
        name: endpoint.provider_name.clone(),
        base_url: endpoint.base_url.clone(),
        api_key: endpoint.api_key.clone(),
        models: vec![endpoint.model.clone()],
        timeout_sec: endpoint.timeout_sec,
        ..Default::default()
    };
    Ok(ResolvedModelRoute {
        provider,
        endpoint,
        price_per_million_rmb: 0.0,
    })
}

fn request_options(settings: &AppSettings, route: &ResolvedModelRoute) -> VisionRequestOptions {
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

fn persist(store: &AppStore, record: &mut VideoRecord) -> Result<()> {
    record.updated_at = now_iso();
    store.upsert_video(record)?;
    save_report_files(record)
}

fn failure<F>(
    store: &AppStore,
    record: &mut VideoRecord,
    stage: &str,
    error: &anyhow::Error,
    callback: &F,
) where
    F: Fn(PipelineProgressEvent) + Send + Sync,
{
    let graceful = runtime::is_graceful_pause(error);
    record.status = if graceful {
        "paused"
    } else if runtime::token().is_cancelled() {
        "cancelled"
    } else {
        "error"
    }
    .into();
    record.error_message = (!graceful).then(|| format!("{error:#}"));
    // Never clear paid results on failure; a checkpoint-write error must remain visible too.
    if !graceful && runtime::current().is_none() {
        runtime::log(runtime::RuntimeLogEntry {
            module: "pipeline".into(),
            stage: stage.into(),
            level: "error".into(),
            message: format!("{error:#}"),
            video_id: Some(record.id.clone()),
            ..Default::default()
        });
    }
    if let Err(persist_error) = persist(store, record) {
        let message = format!("原始错误: {error:#}; 保存失败断点时发生错误: {persist_error:#}");
        runtime::log(runtime::RuntimeLogEntry {
            module: "pipeline".into(),
            stage: stage.into(),
            level: "error".into(),
            message: message.clone(),
            video_id: Some(record.id.clone()),
            ..Default::default()
        });
        emit_progress(callback, &record.id, stage, 0.0, &message, "error");
    }
    emit_progress(
        callback,
        &record.id,
        stage,
        0.0,
        &format!("{error:#}"),
        if graceful { "info" } else { "error" },
    );
}

fn load_video(store: &AppStore, video_id: &str) -> Result<VideoRecord> {
    store
        .get_video(video_id)?
        .ok_or_else(|| anyhow!("未找到视频记录: {video_id}"))
}

async fn local_work<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let permit = runtime::acquire_extract().await?;
    let token = runtime::token();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        with_cancellation_token(token, || {
            crate::frame_picker::check_cancelled()?;
            work()
        })
    })
    .await
    .context("本地处理工作线程失败")??;
    runtime::check_phase()?;
    Ok(result)
}

async fn validate_extraction(record: &VideoRecord) -> Result<bool> {
    if record.extraction.is_none() {
        return Ok(false);
    }
    let record = record.clone();
    local_work(move || Ok(extraction_artifacts_valid(&record))).await
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!("tmp_{}", Uuid::new_v4()));
    let result = (|| {
        fs::write(&temp, bytes)?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn save_report_files(record: &VideoRecord) -> Result<()> {
    let output = Path::new(&record.output_dir);
    fs::create_dir_all(output)?;
    atomic_write(
        &output.join("report.json"),
        &serde_json::to_vec_pretty(record)?,
    )?;
    atomic_write(
        &output.join("report.md"),
        render_markdown_report(record).as_bytes(),
    )
}

// Keep old extraction images in place until a complete replacement has been generated.
// The guard rolls file swaps back if the database write or any install step fails.
struct ExtractionCommit {
    root: PathBuf,
    staging: PathBuf,
    backup: PathBuf,
    old: Vec<OsString>,
    installed: Vec<OsString>,
    committed: bool,
}

fn remove_artifact(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

impl Drop for ExtractionCommit {
    fn drop(&mut self) {
        if !self.committed {
            for name in &self.installed {
                remove_artifact(&self.root.join(name));
            }
            for name in &self.old {
                let _ = fs::rename(self.backup.join(name), self.root.join(name));
            }
        }
        // If a filesystem error prevents rollback, retain the backup for recovery.
        if self.committed
            || fs::read_dir(&self.backup)
                .map(|mut items| items.next().is_none())
                .unwrap_or(false)
        {
            let _ = fs::remove_dir_all(&self.backup);
        }
        let _ = fs::remove_dir_all(&self.staging);
    }
}

fn install_extraction(
    root: &Path,
    staging: &Path,
    extraction: &mut ExtractionResult,
) -> Result<ExtractionCommit> {
    let remap = |path: &str| -> Result<String> {
        Ok(root
            .join(
                Path::new(path)
                    .strip_prefix(staging)
                    .context("抽帧产物路径超出暂存目录")?,
            )
            .to_string_lossy()
            .into())
    };
    for frame in extraction
        .frames
        .iter_mut()
        .chain(extraction.rejected_frames.iter_mut())
    {
        frame.path = remap(&frame.path)?;
    }
    for path in &mut extraction.contact_sheets {
        *path = remap(path)?;
    }
    extraction.cover_path = remap(&extraction.cover_path)?;
    extraction.output_dir = root.to_string_lossy().into();
    fs::write(
        staging.join("selected.json"),
        serde_json::to_vec_pretty(extraction)?,
    )?;
    let mut guard = ExtractionCommit {
        root: root.into(),
        staging: staging.into(),
        backup: root.join(format!(".previous_{}", Uuid::new_v4())),
        old: Vec::new(),
        installed: Vec::new(),
        committed: false,
    };
    fs::create_dir_all(&guard.backup)?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if matches!(
            text.as_ref(),
            "frames" | "rejected_frames" | "cover.jpg" | "selected.json"
        ) || (text.starts_with("contact_sheet") && text.ends_with(".jpg"))
        {
            fs::rename(entry.path(), guard.backup.join(&name))?;
            guard.old.push(name);
        }
    }
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        let name = entry.file_name();
        fs::rename(entry.path(), root.join(&name))?;
        guard.installed.push(name);
    }
    Ok(guard)
}

pub async fn run_stage_extract<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let mut record = load_video(store, video_id)?;
    let previous = record.clone();
    let result = async {
        runtime::check_phase()?;
        record.status = "extracting".into();
        record.error_message = None;
        persist(store, &mut record)?;
        let permit = runtime::acquire_extract().await?;
        let token = runtime::token();
        let video = record.file_path.clone();
        let root = PathBuf::from(&record.output_dir);
        let staging = root.join(format!(".extract_{}", Uuid::new_v4()));
        let worker_staging = staging.clone();
        let config = settings.picker.clone();
        let ffmpeg = resolve_binary(&settings.ffmpeg_path, "ffmpeg");
        let ffprobe = resolve_binary(&settings.ffprobe_path, "ffprobe");
        let callback = on_progress.clone();
        let preview = on_progress.clone();
        let id = video_id.to_string();
        let preview_id = id.clone();
        let preview_count = AtomicUsize::new(0);
        let extracted = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            with_cancellation_token(token, || {
                with_frame_preview(
                    move |path| {
                        if preview_count.fetch_add(1, Ordering::Relaxed) >= 8 {
                            return;
                        }
                        match preview_thumbnail(path) {
                            Ok(thumbnail) => emit_event(
                                &preview,
                                &preview_id,
                                "extract",
                                0.80,
                                "已选出清晰关键帧",
                                "info",
                                Some(&thumbnail),
                                None,
                                None,
                            ),
                            Err(error) => emit_progress(
                                &preview,
                                &preview_id,
                                "extract",
                                0.80,
                                &format!("缩略预览不可用: {error:#}"),
                                "warn",
                            ),
                        }
                    },
                    || {
                        run_overview_extraction(
                            Path::new(&video),
                            &worker_staging,
                            &config,
                            &ffmpeg,
                            &ffprobe,
                            |progress, message| {
                                emit_progress(&callback, &id, "extract", progress, message, "info")
                            },
                        )
                    },
                )
            })
        })
        .await
        .context("抽帧工作线程失败")?;
        let (meta, mut extraction) = match extracted {
            Ok(result) => result,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        if let Err(error) = runtime::check_cancelled() {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        let mut installation = install_extraction(&root, &staging, &mut extraction)?;
        record.meta = Some(meta);
        if previous
            .extraction
            .as_ref()
            .map(|old| previous.cover_path == old.cover_path)
            .unwrap_or(true)
            || !image_valid(&previous.cover_path)
        {
            record.cover_path = extraction.cover_path.clone();
        }
        record.extraction = Some(extraction);
        record.status = "extracted".into();
        record.error_message = None;
        record.updated_at = now_iso();
        if let Err(error) = store.upsert_video(&record) {
            record = previous.clone();
            return Err(error);
        }
        installation.committed = true;
        drop(installation);
        save_report_files(&record)?;
        runtime::check_phase()?;
        emit_event(
            &on_progress,
            video_id,
            "extract_committed",
            1.0,
            "抽帧成果已保存",
            "info",
            record
                .extraction
                .as_ref()
                .and_then(|e| e.frames.first())
                .map(|f| f.path.as_str()),
            None,
            None,
        );
        Ok(())
    }
    .await;
    if let Err(error) = result {
        failure(store, &mut record, "extract", &error, &on_progress);
        return Err(error);
    }
    Ok(record)
}

pub async fn run_stage_overview<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let mut record = load_video(store, video_id)?;
    let result = async {
        runtime::check_phase()?;
        if !validate_extraction(&record).await? {
            return Err(anyhow!("抽帧产物缺失或损坏，请先重新抽帧"));
        }
        let extraction = record.extraction.as_ref().unwrap();
        let route = stage_model(store, settings, "overview")?;
        let duration = record.meta.as_ref().unwrap().duration;
        let limit = settings.max_overview_sheets_per_call;
        let sheets: Vec<_> = extraction
            .contact_sheets
            .iter()
            .take(if limit == 0 { usize::MAX } else { limit })
            .cloned()
            .collect();
        let index = extraction
            .frames
            .iter()
            .map(|frame| {
                format!(
                    "#{:02} | {} ({:.1}s) | {} | 变化分 {:.2}",
                    frame.index, frame.timecode, frame.timestamp, frame.kind, frame.score
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let vars = [
            ("filename", record.filename.clone()),
            ("duration_str", fmt_clock(duration)),
            ("duration_sec", format!("{duration:.1}")),
            ("frame_count", extraction.frames.len().to_string()),
            ("sheet_count", sheets.len().to_string()),
            ("frame_index_table", index),
        ];
        let user = render_template(&settings.prompts.overview_user_prompt, &vars);
        let system = render_template(&settings.prompts.overview_system_prompt, &vars);
        record.status = "overviewing".into();
        record.error_message = None;
        persist(store, &mut record)?;
        emit_progress(
            &on_progress,
            video_id,
            "overview",
            0.2,
            &format!(
                "发送 {} 张总览图至 {} / {}",
                sheets.len(),
                route.provider.name,
                route.endpoint.model
            ),
            "info",
        );
        let response = call_vision_model_with_options(
            &route.endpoint,
            &system,
            &user,
            &sheets,
            0,
            90,
            &request_options(settings, &route),
        )
        .await?;
        let mut overview = parse_overview_json(
            &response.content,
            duration,
            &record.filename,
            response.model_used,
            response.usage,
            response.elapsed_ms,
        );
        overview.rendered_prompt = user;
        overview.rendered_system_prompt = system;
        overview.estimated_cost_rmb = response.estimated_cost_rmb;
        record.overview = Some(overview);
        record.status = "overview_done".into();
        record.error_message = None;
        persist(store, &mut record)?;
        runtime::check_phase()?;
        emit_progress(
            &on_progress,
            video_id,
            "overview",
            1.0,
            "总览结果与实际提示词已保存",
            "info",
        );
        Ok(())
    }
    .await;
    if let Err(error) = result {
        failure(store, &mut record, "overview", &error, &on_progress);
        return Err(error);
    }
    Ok(record)
}

fn detail_prompts(
    settings: &AppSettings,
    overview: &OverviewResult,
    segment: &DetailSegment,
    padded_start: f64,
    padded_end: f64,
    frames: &[FrameItem],
) -> (String, String) {
    let table = frames
        .iter()
        .map(|frame| {
            format!(
                "#{:02} | {} ({:.2}s) | 清晰度 {:.1}",
                frame.index, frame.timecode, frame.timestamp, frame.quality.sharpness
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let vars = [
        ("overview_summary", overview.overall_summary.clone()),
        ("segment_label", segment.label.clone()),
        ("segment_start_str", fmt_clock(padded_start)),
        ("segment_end_str", fmt_clock(padded_end)),
        ("segment_start_sec", format!("{padded_start:.1}")),
        ("segment_end_sec", format!("{padded_end:.1}")),
        ("segment_reason", segment.reason.clone()),
        ("detail_frame_table", table),
    ];
    (
        render_template(&settings.prompts.detail_system_prompt, &vars),
        render_template(&settings.prompts.detail_user_prompt, &vars),
    )
}

/// Heals model-produced segment timestamps instead of failing the whole video
/// (spec §2.1): NaN/inf dropped with a warning; reversed ranges swapped;
/// out-of-bounds clamped; too-short ranges widened toward 2 s inside the video.
/// Returns the healed segments plus human-readable warnings for the log feed.
pub fn sanitize_detail_segments(
    segments: Vec<DetailSegment>,
    duration: f64,
) -> (Vec<DetailSegment>, Vec<String>) {
    let duration = duration.max(0.0);
    let mut healed = Vec::with_capacity(segments.len());
    let mut warnings = Vec::new();
    for mut segment in segments {
        if !segment.start_sec.is_finite() || !segment.end_sec.is_finite() {
            warnings.push(format!(
                "细节片段「{}」的起止时间含非数值，已自动跳过",
                segment.label
            ));
            continue;
        }
        let raw_start = segment.start_sec;
        let raw_end = segment.end_sec;
        let mut start = raw_start.clamp(0.0, duration);
        let mut end = raw_end.clamp(0.0, duration);
        if raw_start > raw_end {
            std::mem::swap(&mut start, &mut end);
            warnings.push(format!(
                "细节片段「{}」起止时间写反（{start:.1}s ~ {end:.1}s），已自动交换",
                segment.label
            ));
        } else if start < 0.0 || end > duration + 1e-9 {
            warnings.push(format!(
                "细节片段「{}」超出视频范围（{start:.1}s ~ {end:.1}s），已自动修正到 [0, {:.2}s]",
                segment.label,
                duration
            ));
        }
        if end - start < 0.5 && duration > 0.0 {
            // Widen short/zero-length segments around their midpoint to about 2 s.
            let mid = (start + end) / 2.0;
            start = (mid - 1.0).max(0.0);
            end = (mid + 1.0).min(duration);
            if end - start < 0.5 {
                start = 0.0;
                end = duration;
            }
            if end - start >= 0.5 {
                warnings.push(format!(
                    "细节片段「{}」时长过短，已自动扩展为 {:.1}s ~ {:.1}s",
                    segment.label, start, end
                ));
            }
        }
        if duration > 0.0 && end - start < 0.5 {
            warnings.push(format!(
                "细节片段「{}」时长过短且无法在视频内扩展，已自动跳过",
                segment.label
            ));
            continue;
        }
        if (start - segment.start_sec).abs() > 1e-9
            || (end - segment.end_sec).abs() > 1e-9
        {
            segment.start_sec = start;
            segment.end_sec = end;
        }
        healed.push(segment);
    }
    (healed, warnings)
}

fn merge_tags_dedup(base: &[String], details: &[SegmentDetailResult]) -> Vec<String> {
    let mut tags = Vec::new();
    for tag in base
        .iter()
        .chain(details.iter().flat_map(|detail| detail.extra_tags.iter()))
    {
        if !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    tags
}

fn fallback_merge(overview: &OverviewResult, details: &[SegmentDetailResult]) -> EnrichedResult {
    let mut text = overview.overall_summary.clone();
    if !details.is_empty() {
        text.push_str("\n\n【高清细节补充】\n");
    }
    for detail in details {
        text.push_str(&format!(
            "\n- **{} ~ {} · {}**：{}\n",
            fmt_clock(detail.start_sec),
            fmt_clock(detail.end_sec),
            detail.label,
            detail.detailed_description
        ));
        if !detail.visible_text.is_empty() {
            text.push_str(&format!("  画面文字：{}\n", detail.visible_text.join("、")));
        }
    }
    EnrichedResult {
        rendered_prompt: String::new(),
        rendered_system_prompt: String::new(),
        estimated_cost_rmb: 0.0,
        enriched_summary: text,
        merged_tags: merge_tags_dedup(&overview.tags, details),
        key_takeaways: details
            .iter()
            .flat_map(|detail| detail.key_details.iter().take(2).cloned())
            .collect(),
        raw_response: String::new(),
        model_used: "structured-merge".into(),
        usage: TokenUsage::default(),
        elapsed_ms: 0,
    }
}

async fn run_detail_inner<F>(
    store: &AppStore,
    settings: &AppSettings,
    record: &mut VideoRecord,
    callback: &F,
) -> Result<()>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    runtime::check_phase()?;
    if !overview_result_valid(record) {
        return Err(anyhow!("请先完成有效的总览分析"));
    }
    let overview = record.overview.clone().unwrap();
    let duration = record
        .meta
        .as_ref()
        .map(|meta| meta.duration)
        .unwrap_or(0.0);
    if !duration.is_finite() || duration <= 0.0 {
        return Err(anyhow!("视频时长无效，请重新读取视频"));
    }
    // Stage-2 entry self-healing (V12-02): never abort a video because the model
    // produced 26.0 for a 25.96 s clip. Heal, warn, persist back, and continue.
    let (segments_all, warnings) = sanitize_detail_segments(overview.detail_segments.clone(), duration);
    for warning in warnings {
        emit_progress(callback, &record.id, "detail", 0.0, &warning, "warn");
    }
    if segments_all != overview.detail_segments {
        let mut healed_overview = overview.clone();
        healed_overview.detail_segments = segments_all.clone();
        record.overview = Some(healed_overview);
        persist(store, record)?;
    }
    let segments: Vec<_> = segments_all
        .iter()
        .filter(|segment| segment.enabled)
        .take(settings.detail_extraction.max_segments.max(1))
        .cloned()
        .collect();
    // Zero valid segments: skip stage 2 entirely and complete via overview merge.
    if segments.is_empty() {
        record.status = "detailing".into();
        record.error_message = None;
        record.enriched = Some(fallback_merge(&overview, &[]));
        record.status = "completed".into();
        persist(store, record)?;
        emit_progress(
            callback,
            &record.id,
            "enrich",
            1.0,
            "没有可执行的细节片段，已基于总览直接完成融合",
            "info",
        );
        return Ok(());
    }
    record.status = "detailing".into();
    record.error_message = None;
    persist(store, record)?;
    let root = Path::new(&record.output_dir).join("detail_segments");
    fs::create_dir_all(&root)?;
    let mut selected = Vec::with_capacity(segments.len());
    let mut changed = false;
    // Resolve only when a request is actually needed; a paused merge does not require the
    // already-completed detail provider to remain configured.
    for (idx, segment) in segments.iter().enumerate() {
        runtime::check_phase()?;
        let completed = if let Some(detail) = record
            .detail_results
            .iter()
            .find(|detail| detail.segment_id == segment.id && !runtime::is_forced_restart())
            .cloned()
        {
            let segment = segment.clone();
            let settings = settings.clone();
            let overview = overview.clone();
            local_work(move || {
                if !detail_artifacts_valid(&detail, &segment, &settings, duration) {
                    return Ok(None);
                }
                let (system, user) = detail_prompts(
                    &settings,
                    &overview,
                    &segment,
                    detail.padded_start_sec,
                    detail.padded_end_sec,
                    &detail.frames,
                );
                Ok(
                    (detail.rendered_prompt == user && detail.rendered_system_prompt == system)
                        .then_some(detail),
                )
            })
            .await?
        } else {
            None
        };
        if let Some(detail) = completed {
            emit_event(
                callback,
                &record.id,
                "detail",
                idx as f32 / (segments.len() + 1) as f32,
                "复用已完成片段，未重复调用模型",
                "info",
                detail.contact_sheets.first().map(String::as_str),
                Some(segment),
                None,
            );
            selected.push(detail);
            continue;
        }
        let progress = idx as f32 / (segments.len() + 1) as f32;
        emit_event(
            callback,
            &record.id,
            "detail",
            progress,
            &format!("二次抽帧：{}", segment.label),
            "info",
            None,
            Some(segment),
            None,
        );
        let mut hasher = DefaultHasher::new();
        segment.id.hash(&mut hasher);
        let checkpoint = root.join(format!("seg_{:016x}.json", hasher.finish()));
        let config_value = serde_json::to_value(&settings.detail_extraction)?;
        type Artifacts = (f64, f64, Vec<FrameItem>, Vec<String>);
        let cache_path = checkpoint.clone();
        let expected_segment = serde_json::to_value(segment)?;
        let expected_config = config_value.clone();
        let cached_artifacts = local_work(move || {
            let cached = fs::read(cache_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            Ok(cached
                .as_ref()
                .filter(|value| {
                    value.get("segment") == Some(&expected_segment)
                        && value.get("config") == Some(&expected_config)
                })
                .and_then(|value| value.get("artifacts"))
                .and_then(|value| serde_json::from_value::<Artifacts>(value.clone()).ok())
                .filter(|(_, _, frames, sheets)| {
                    !frames.is_empty()
                        && !sheets.is_empty()
                        && frames.iter().all(|frame| image_valid(&frame.path))
                        && sheets.iter().all(|path| image_valid(path))
                }))
        })
        .await?;
        let (padded_start, padded_end, frames, sheets) = if let Some(artifacts) = cached_artifacts {
            artifacts
        } else {
            let permit = runtime::acquire_extract().await?;
            let token = runtime::token();
            let video = record.file_path.clone();
            let directory = root.join(format!("seg_{:016x}_{}", hasher.finish(), Uuid::new_v4()));
            let worker_directory = directory.clone();
            let worker_segment = segment.clone();
            let preview_segment = segment.clone();
            let preview_count = AtomicUsize::new(0);
            let preview = callback.clone();
            let id = record.id.clone();
            let config = settings.detail_extraction.clone();
            let ffmpeg = resolve_binary(&settings.ffmpeg_path, "ffmpeg");
            let extracted = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                with_cancellation_token(token, || {
                    with_frame_preview(
                        move |path| {
                            if preview_count.fetch_add(1, Ordering::Relaxed) >= 8 {
                                return;
                            }
                            match preview_thumbnail(path) {
                                Ok(thumbnail) => emit_event(
                                    &preview,
                                    &id,
                                    "detail",
                                    progress,
                                    "细节关键帧已就绪",
                                    "info",
                                    Some(&thumbnail),
                                    Some(&preview_segment),
                                    None,
                                ),
                                Err(error) => emit_progress(
                                    &preview,
                                    &id,
                                    "detail",
                                    progress,
                                    &format!("细节缩略预览不可用: {error:#}"),
                                    "warn",
                                ),
                            }
                        },
                        || {
                            extract_detail_segment_frames(
                                Path::new(&video),
                                &worker_directory,
                                worker_segment.start_sec,
                                worker_segment.end_sec,
                                duration,
                                &config,
                                &ffmpeg,
                            )
                        },
                    )
                })
            })
            .await
            .context("细节抽帧工作线程失败")?;
            let artifacts = match extracted {
                Ok(value) => value,
                Err(error) => {
                    let _ = fs::remove_dir_all(directory);
                    return Err(error);
                }
            };
            atomic_write(
                &checkpoint,
                &serde_json::to_vec_pretty(
                    &json!({ "segment": segment, "config": config_value, "artifacts": artifacts }),
                )?,
            )?;
            artifacts
        };
        runtime::check_phase()?;
        let route = stage_model(store, settings, "detail")?;
        let (system, user) = detail_prompts(
            settings,
            &overview,
            segment,
            padded_start,
            padded_end,
            &frames,
        );
        let (images, resize) = if settings.detail_extraction.send_mode == "individual" {
            (
                frames.iter().map(|frame| frame.path.clone()).collect(),
                settings.detail_extraction.individual_max_width,
            )
        } else {
            (sheets.clone(), 0)
        };
        emit_event(
            callback,
            &record.id,
            "detail",
            progress,
            &format!(
                "细节精看：{} / {}",
                route.provider.name, route.endpoint.model
            ),
            "info",
            sheets.first().map(String::as_str),
            Some(segment),
            None,
        );
        let response = call_vision_model_with_options(
            &route.endpoint,
            &system,
            &user,
            &images,
            resize,
            settings.detail_extraction.detail_jpeg_quality,
            &request_options(settings, &route),
        )
        .await?;
        let value = extract_json_value(&response.content).unwrap_or_else(|| json!({}));
        let description = json_str(&value, "detailed_description");
        let detail = SegmentDetailResult {
            rendered_prompt: user,
            rendered_system_prompt: system,
            estimated_cost_rmb: response.estimated_cost_rmb,
            segment_id: segment.id.clone(),
            label: segment.label.clone(),
            start_sec: segment.start_sec,
            end_sec: segment.end_sec,
            padded_start_sec: padded_start,
            padded_end_sec: padded_end,
            reason: segment.reason.clone(),
            frames,
            contact_sheets: sheets,
            detailed_description: if description.is_empty() {
                response.content.trim().into()
            } else {
                description
            },
            key_details: json_string_vec(&value, "key_details"),
            visible_text: json_string_vec(&value, "visible_text"),
            objects_and_subjects: json_string_vec(&value, "objects_and_subjects"),
            extra_tags: json_string_vec(&value, "extra_tags"),
            raw_response: response.content,
            model_used: response.model_used,
            usage: response.usage,
            elapsed_ms: response.elapsed_ms,
        };
        // Upsert one finished segment; never replace the vector with only this run's prefix.
        if let Some(existing) = record
            .detail_results
            .iter_mut()
            .find(|item| item.segment_id == segment.id)
        {
            *existing = detail.clone();
        } else {
            record.detail_results.push(detail.clone());
        }
        selected.push(detail);
        changed = true;
        persist(store, record)?;
        runtime::check_phase()?;
    }
    runtime::check_phase()?;
    let configured_merge = runtime::routing_override()
        .map(|r| r.use_llm_merge)
        .unwrap_or(settings.prompts.use_llm_merge && settings.model_routing.use_llm_merge);
    let use_llm = configured_merge && !selected.is_empty();
    if !use_llm {
        record.enriched = Some(fallback_merge(&overview, &selected));
    } else {
        let findings = selected.iter().enumerate().map(|(idx, detail)| format!(
            "【片段 {}】{}（{} ~ {}）\n细节描述：{}\n关键细节：{}\n画面文字：{}\n主体元素：{}\n补充标签：{}",
            idx + 1, detail.label, fmt_clock(detail.start_sec), fmt_clock(detail.end_sec), detail.detailed_description,
            detail.key_details.join("；"), detail.visible_text.join("、"), detail.objects_and_subjects.join("、"), detail.extra_tags.join("、")))
            .collect::<Vec<_>>().join("\n---\n");
        let vars = [
            ("filename", record.filename.clone()),
            ("duration_str", fmt_clock(duration)),
            ("overview_summary", overview.overall_summary.clone()),
            ("tags", overview.tags.join("、")),
            ("detail_findings", findings),
        ];
        let user = render_template(&settings.prompts.merge_user_prompt, &vars);
        let system = render_template(&settings.prompts.merge_system_prompt, &vars);
        let can_reuse = !runtime::is_forced_restart()
            && !changed
            && record
                .enriched
                .as_ref()
                .map(|enriched| {
                    !enriched.enriched_summary.trim().is_empty()
                        && !enriched.raw_response.trim().is_empty()
                        && enriched.rendered_prompt == user
                        && enriched.rendered_system_prompt == system
                })
                .unwrap_or(false);
        if !can_reuse {
            let route = stage_model(store, settings, "merge")?;
            record.status = "enriching".into();
            persist(store, record)?;
            emit_progress(
                callback,
                &record.id,
                "enrich",
                0.9,
                &format!(
                    "融合细节：{} / {}",
                    route.provider.name, route.endpoint.model
                ),
                "info",
            );
            let stream_callback = callback.clone();
            let stream_video = record.id.clone();
            let response = crate::vision_client::call_text_model_streaming(
                &route.endpoint,
                &system,
                &user,
                &request_options(settings, &route),
                move |chunk| {
                    emit_event(
                        &stream_callback,
                        &stream_video,
                        "enrich",
                        0.95,
                        "正在流式融合细节",
                        "info",
                        None,
                        None,
                        Some(chunk),
                    )
                },
            )
            .await?;
            let value = extract_json_value(&response.content).unwrap_or_else(|| json!({}));
            let summary = json_str(&value, "enriched_summary");
            let tags = json_string_vec(&value, "merged_tags");
            record.enriched = Some(EnrichedResult {
                rendered_prompt: user,
                rendered_system_prompt: system,
                estimated_cost_rmb: response.estimated_cost_rmb,
                enriched_summary: if summary.is_empty() {
                    response.content.trim().into()
                } else {
                    summary
                },
                merged_tags: if tags.is_empty() {
                    merge_tags_dedup(&overview.tags, &selected)
                } else {
                    tags
                },
                key_takeaways: json_string_vec(&value, "key_takeaways"),
                raw_response: response.content,
                model_used: response.model_used,
                usage: response.usage,
                elapsed_ms: response.elapsed_ms,
            });
        }
    }
    record.status = "completed".into();
    record.error_message = None;
    persist(store, record)?;
    emit_event(
        callback,
        &record.id,
        "enrich",
        1.0,
        "分析成果与报告已保存",
        "info",
        None,
        None,
        record
            .enriched
            .as_ref()
            .map(|enriched| enriched.enriched_summary.as_str()),
    );
    Ok(())
}

pub async fn run_stage_detail_and_enrich<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let mut record = load_video(store, video_id)?;
    if let Err(error) = run_detail_inner(store, settings, &mut record, &on_progress).await {
        let stage = if record.status == "enriching" {
            "enrich"
        } else {
            "detail"
        };
        failure(store, &mut record, stage, &error, &on_progress);
        return Err(error);
    }
    Ok(record)
}

/// Queue retry uses this same entry point. Only valid existing stages/segments are skipped.
pub async fn run_full_pipeline<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let start = Instant::now();
    runtime::check_phase()?;
    let mut record = load_video(store, video_id)?;
    if runtime::is_forced_restart() || !validate_extraction(&record).await? {
        record = run_stage_extract(store, settings, video_id, on_progress.clone()).await?;
    } else {
        emit_progress(
            &on_progress,
            video_id,
            "extract",
            1.0,
            "复用已验证的抽帧产物",
            "info",
        );
    }
    runtime::check_phase()?;
    if runtime::is_forced_restart() || !overview_result_valid(&record) {
        record = run_stage_overview(store, settings, video_id, on_progress.clone()).await?;
    } else {
        emit_progress(
            &on_progress,
            video_id,
            "overview",
            1.0,
            "复用已完成的总览，未重复调用模型",
            "info",
        );
    }
    runtime::check_phase()?;
    if settings.auto_run_detail_pass && settings.concurrency.auto_run_detail_pass {
        record =
            run_stage_detail_and_enrich(store, settings, video_id, on_progress.clone()).await?;
    } else {
        record.status = "overview_done".into();
        record.error_message = None;
        persist(store, &mut record)?;
    }
    emit_progress(
        &on_progress,
        video_id,
        "done",
        1.0,
        &format!("流程完成，耗时 {:.1}s", start.elapsed().as_secs_f64()),
        "info",
    );
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_picker::hidden_cmd;
    fn segment(start: f64, end: f64) -> DetailSegment {
        DetailSegment {
            id: Uuid::new_v4().to_string(),
            start_sec: start,
            end_sec: end,
            label: "测试片段".into(),
            reason: "r".into(),
            priority: "high".into(),
            enabled: true,
        }
    }

    #[test]
    fn detail_segment_timestamps_are_healed_never_fatal() {
        let duration = 25.96;
        // The exact V12-02 production killer plus reversed and ultra-short ranges.
        let (healed, warnings) = sanitize_detail_segments(
            vec![segment(20.0, 26.0), segment(10.0, 5.0), segment(3.0, 3.05)],
            duration,
        );
        assert_eq!(healed.len(), 3);
        assert_eq!(healed[0].start_sec, 20.0);
        assert!(healed[0].end_sec <= duration, "26.0 must clamp below {duration}");
        assert_eq!(healed[0].end_sec, 25.96);
        assert!(healed[1].start_sec < healed[1].end_sec, "写反的片段必须被交换");
        assert_eq!((healed[1].start_sec, healed[1].end_sec), (5.0, 10.0));
        assert!(
            healed[2].end_sec - healed[2].start_sec >= 0.5,
            "超短片段应自动扩展到接近 2 秒"
        );
        assert!(!warnings.is_empty());
        for segment in &healed {
            assert!(segment.start_sec.is_finite() && segment.end_sec.is_finite());
            assert!(segment.start_sec >= 0.0 && segment.end_sec <= duration + 1e-9);
        }
        // NaN / infinity are dropped with a warning instead of aborting the video.
        let (dropped, warnings) =
            sanitize_detail_segments(vec![segment(f64::NAN, 5.0), segment(1.0, f64::INFINITY)], duration);
        assert!(dropped.is_empty());
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn parse_overview_never_rounds_past_duration() {
        // duration 25.96 with model end_sec 25.98 used to round UP to 26.0 and
        // abort stage 2; it must now floor back inside the video range.
        let raw = r#"{"title":"t","overall_summary":"s","detail_segments":[{"start_sec":25.0,"end_sec":25.98,"label":"a","reason":"r"}]}"#;
        let overview = parse_overview_json(raw, 25.96, "f.mp4", "m".into(), TokenUsage::default(), 0);
        assert_eq!(overview.detail_segments.len(), 1);
        let segment = &overview.detail_segments[0];
        assert_eq!(segment.end_sec, 25.9);
        assert!(segment.end_sec <= 25.96 && segment.start_sec <= segment.end_sec);
    }

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Semaphore;

    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let count = socket.read(&mut chunk).await.unwrap();
            if count == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..count]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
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

    async fn reply(socket: &mut tokio::net::TcpStream, content: Value, model: &str) {
        let body = json!({ "model": model, "choices": [{ "message": { "content": content.as_str().map(str::to_string).unwrap_or_else(|| content.to_string()) } }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 50, "total_tokens": 150 } }).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn test_end_to_end_coarse_to_fine_pipeline() {
        let ffmpeg = resolve_binary("", "ffmpeg");
        let root = std::env::temp_dir().join(format!("videoscan_e2e_{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let video = root.join("demo.mp4");
        let generated = hidden_cmd(&ffmpeg)
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=320x180:d=3",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:d=4",
                "-f",
                "lavfi",
                "-i",
                "smptebars=s=320x180:d=3",
                "-filter_complex",
                "[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .arg(&video)
            .status()
            .expect("FFmpeg must be available for E2E acceptance");
        assert!(generated.success());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let context = runtime::RuntimeContext {
            token: tokio_util::sync::CancellationToken::new(),
            extract_slots: Arc::new(Semaphore::new(1)),
            vlm_slots: Arc::new(Semaphore::new(1)),
            extract_active: Arc::new(AtomicUsize::new(0)),
            vlm_active: Arc::new(AtomicUsize::new(0)),
        };
        let observed = context.clone();
        let seen = requests.clone();
        let server = tokio::spawn(async move {
            for index in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_http_request(&mut socket).await;
                assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 1);
                assert_eq!(observed.extract_active.load(Ordering::SeqCst), 0);
                let body: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let expected_model = ["overview-v1", "detail-v1", "merge-v1", "ask-v1"][index];
                assert_eq!(body["model"], expected_model);
                if index < 2 || index == 3 {
                    assert!(request.contains("data:image/jpeg;base64,"));
                }
                if index == 3 {
                    assert!(
                        request.contains("00:04")
                            && request.contains("棋盘格")
                            && request.contains("动态几何测试画面")
                    );
                }
                assert!(request.to_lowercase().contains("x-videoscan-test: custom"));
                seen.lock().unwrap().push(body);
                let content = match index {
                    0 => {
                        json!({ "title": "多场景色彩与动态测试视频", "overall_summary": "静态蓝色开场，动态几何测试画面，SMPTE彩色条收尾。", "tags": ["测试素材", "动态画面", "色卡"],
                        "timeline": [{ "start_sec": 0, "end_sec": 3, "summary": "静态蓝色开场" }, { "start_sec": 3, "end_sec": 7, "summary": "动态几何测试画面" }],
                        "highlights": [{ "start_sec": 3.5, "end_sec": 6.5, "title": "高动态图形变化段", "reason": "快速变化" }],
                        "detail_segments": [{ "start_sec": 3.5, "end_sec": 6.5, "label": "动态测试图细节段", "reason": "计时数字和棋盘格细节", "priority": "high" }] })
                    }
                    1 => {
                        json!({ "detailed_description": "白色计时器与棋盘格背景上的移动色块。", "key_details": ["中央计时器清晰可读"],
                        "visible_text": ["00:04", "00:05"], "objects_and_subjects": ["计时器", "棋盘格"], "extra_tags": ["计时器", "棋盘格"] })
                    }
                    2 => {
                        json!({ "enriched_summary": "蓝色开场后出现清晰计时器00:04~00:05和棋盘格，最后是色条。", "merged_tags": ["色卡", "计时器", "棋盘格"], "key_takeaways": ["3.5~6.5秒为动态高信息段"] })
                    }
                    _ => json!("在 [00:04] 可以看到计时器和棋盘格。"),
                };
                reply(&mut socket, content, expected_model).await;
            }
        });
        let store = AppStore::open(&root).unwrap();
        let provider = ProviderConfig {
            id: "e2e".into(),
            name: "E2E".into(),
            base_url: format!("http://{address}/v1"),
            api_key: "test-key".into(),
            models: vec![
                "overview-v1".into(),
                "detail-v1".into(),
                "merge-v1".into(),
                "ask-v1".into(),
            ],
            price_per_million_rmb: 10.0,
            headers: BTreeMap::from([("X-VideoScan-Test".into(), "custom".into())]),
            ..Default::default()
        };
        store.upsert_provider(&provider).unwrap();
        let mut settings = AppSettings::default();
        settings.workspace_dir = root.join("out").to_string_lossy().into();
        for (route, model) in [
            (&mut settings.model_routing.overview, "overview-v1"),
            (&mut settings.model_routing.detail, "detail-v1"),
            (&mut settings.model_routing.merge, "merge-v1"),
            (&mut settings.model_routing.ask, "ask-v1"),
        ] {
            route.provider_id = provider.id.clone();
            route.model = model.into();
        }
        settings.prompts.overview_system_prompt = "Overview {{filename}}".into();
        settings.prompts.detail_system_prompt = "Detail {{segment_label}}".into();
        settings.prompts.merge_system_prompt = "Merge {{filename}}".into();
        settings.picker.mode = "custom".into();
        settings.picker.custom_budget = Some(8);
        settings.picker.sample_fps = 2.0;
        let id = Uuid::new_v4().to_string();
        let output = root.join("out/demo");
        let record = VideoRecord {
            project_id: "default".into(),
            source_folder: root.to_string_lossy().into(),
            edge_hash: String::new(),
            cover_path: String::new(),
            starred: false,
            manual_tags: Vec::new(),
            exported_clips: Vec::new(),
            id: id.clone(),
            file_path: video.to_string_lossy().into(),
            filename: "demo.mp4".into(),
            output_dir: output.to_string_lossy().into(),
            status: "idle".into(),
            error_message: None,
            meta: None,
            extraction: None,
            overview: None,
            detail_results: Vec::new(),
            enriched: None,
            created_at: now_iso(),
            updated_at: now_iso(),
        };
        store.upsert_video(&record).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let finished = runtime::scope(
            context.clone(),
            run_full_pipeline(&store, &settings, &id, move |event| {
                captured
                    .lock()
                    .unwrap()
                    .push(serde_json::to_value(event).unwrap())
            }),
        )
        .await
        .unwrap();
        assert_eq!(context.extract_active.load(Ordering::SeqCst), 0);
        assert_eq!(context.vlm_active.load(Ordering::SeqCst), 0);
        let answer = runtime::scope(
            context.clone(),
            crate::ask_video::ask(&store, &settings, &id, "计时器何时出现？"),
        )
        .await
        .unwrap();
        assert!(answer.content.contains("[00:04]"));
        assert_eq!(answer.citations.len(), 1);
        assert_eq!(answer.citations[0].sec, 4.0);
        let chats = store.list_video_chats(&id).unwrap();
        assert_eq!(chats.len(), 2);
        assert_eq!(chats[0].role, "user");
        assert_eq!(chats[1].id, answer.id);
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(finished.status, "completed");
        assert!(extraction_artifacts_valid(&finished));
        let extraction = finished.extraction.as_ref().unwrap();
        assert_eq!(extraction.contact_sheets.len(), 1);
        assert!(!extraction.rejected_frames.is_empty());
        assert!(extraction.rejected_frames.len() <= 12);
        for frame in &extraction.rejected_frames {
            assert_eq!(frame.kind, "rejected");
            assert!(!frame.note.is_empty());
            let thumb = image::open(&frame.path).unwrap();
            assert!(thumb.width() <= 320 && thumb.height() <= 180);
        }
        assert_eq!(finished.cover_path, extraction.cover_path);
        assert!(image_valid(&finished.cover_path));
        let overview = finished.overview.as_ref().unwrap();
        assert_eq!(overview.title, "多场景色彩与动态测试视频");
        assert_eq!(overview.detail_segments.len(), 1);
        assert_eq!(finished.detail_results.len(), 1);
        assert!(finished.detail_results[0]
            .visible_text
            .contains(&"00:04".into()));
        assert!(finished
            .enriched
            .as_ref()
            .unwrap()
            .enriched_summary
            .contains("计时器"));
        let sent = requests.lock().unwrap();
        for (index, (system, user, cost)) in [
            (
                &overview.rendered_system_prompt,
                &overview.rendered_prompt,
                overview.estimated_cost_rmb,
            ),
            (
                &finished.detail_results[0].rendered_system_prompt,
                &finished.detail_results[0].rendered_prompt,
                finished.detail_results[0].estimated_cost_rmb,
            ),
            (
                &finished.enriched.as_ref().unwrap().rendered_system_prompt,
                &finished.enriched.as_ref().unwrap().rendered_prompt,
                finished.enriched.as_ref().unwrap().estimated_cost_rmb,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(sent[index]["messages"][0]["content"], *system);
            let actual_user = if index < 2 {
                &sent[index]["messages"][1]["content"][0]["text"]
            } else {
                &sent[index]["messages"][1]["content"]
            };
            assert_eq!(actual_user, user);
            assert!(!user.contains("{{"));
            assert!((cost - 0.0015).abs() < 0.000001);
        }
        drop(sent);
        {
            let recorded = events.lock().unwrap();
            let previews = recorded
                .iter()
                .filter(|event| event["stage"] == "extract")
                .filter_map(|event| event["previewFramePath"].as_str())
                .collect::<Vec<_>>();
            assert!(!previews.is_empty() && previews.len() <= 8);
            for data in previews {
                assert!(data.starts_with("data:image/jpeg;base64,"));
                let bytes = BASE64.decode(data.split_once(',').unwrap().1).unwrap();
                let image = image::load_from_memory(&bytes).unwrap();
                assert!(image.width() <= 160 && image.height() <= 90);
            }
            assert_eq!(
                recorded
                    .iter()
                    .filter(|event| event["stage"] == "extract_committed")
                    .count(),
                1
            );
            assert!(!recorded
                .iter()
                .filter_map(|event| event["previewFramePath"].as_str())
                .any(|path| path.contains(".extract_")));
        }
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["activeSegment"].is_object()));
        assert!(output.join("report.md").is_file() && output.join("report.json").is_file());
        assert_eq!(store.list_videos(Some("棋盘格"), None).unwrap().len(), 1);
        let ocr = store.global_search("00:04", "ocr").unwrap();
        assert!(ocr
            .ocr_hits
            .iter()
            .any(|hit| hit.video_id == id && hit.timestamp_sec >= 3.5 && hit.timestamp_sec <= 6.5));
        let moments = store.global_search("动态几何", "moments").unwrap();
        assert!(moments
            .moment_hits
            .iter()
            .any(|hit| hit.video_id == id && hit.kind == "timeline" && hit.start_sec == 3.0));
        // The server has closed. A second full run must reuse all paid results.
        let resumed = run_full_pipeline(&store, &settings, &id, |_| {})
            .await
            .unwrap();
        assert_eq!(resumed.status, "completed");

        // Add a second segment, fail its HTTP call once, then resume. The first segment
        // and previous merged report must survive, and neither is requested again.
        let second = DetailSegment {
            id: Uuid::new_v4().to_string(),
            start_sec: 7.0,
            end_sec: 9.0,
            label: "新增色条精看段".into(),
            reason: "辨认尾部色条".into(),
            priority: "medium".into(),
            enabled: true,
        };
        let mut edited = resumed.clone();
        edited
            .overview
            .as_mut()
            .unwrap()
            .detail_segments
            .push(second.clone());
        store.upsert_video(&edited).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let retry_server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_http_request(&mut socket).await;
                assert!(request.contains("新增色条精看段"));
                assert!(!request.contains("动态测试图细节段"));
                if attempt == 0 {
                    socket.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
                } else {
                    reply(&mut socket, json!({ "detailed_description": "尾部标准彩色条。", "key_details": ["多种饱和彩色条"],
                        "visible_text": [], "objects_and_subjects": ["色条"], "extra_tags": ["标准色条"] }), "detail-v1").await;
                }
            }
        });
        let mut retry_provider = provider.clone();
        retry_provider.base_url = format!("http://{address}/v1");
        store.upsert_provider(&retry_provider).unwrap();
        settings.concurrency.max_retries = 0;
        settings.prompts.use_llm_merge = false;
        assert!(run_stage_detail_and_enrich(&store, &settings, &id, |_| {})
            .await
            .is_err());
        let failed = store.get_video(&id).unwrap().unwrap();
        assert_eq!(failed.status, "error");
        assert_eq!(
            serde_json::to_value(&failed.detail_results).unwrap(),
            serde_json::to_value(&resumed.detail_results).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&failed.enriched).unwrap(),
            serde_json::to_value(&resumed.enriched).unwrap()
        );
        let mut hasher = DefaultHasher::new();
        second.id.hash(&mut hasher);
        let checkpoint = output
            .join("detail_segments")
            .join(format!("seg_{:016x}.json", hasher.finish()));
        let artifacts: Value = serde_json::from_slice(&fs::read(checkpoint).unwrap()).unwrap();
        let completed = run_stage_detail_and_enrich(&store, &settings, &id, |_| {})
            .await
            .unwrap();
        retry_server.await.unwrap();
        assert_eq!(completed.status, "completed");
        assert_eq!(completed.detail_results.len(), 2);
        assert_eq!(
            completed.detail_results[0].raw_response,
            resumed.detail_results[0].raw_response
        );
        assert_eq!(
            completed.detail_results[1].frames[0].path,
            artifacts["artifacts"][2][0]["path"].as_str().unwrap()
        );
        assert_eq!(
            completed.enriched.as_ref().unwrap().model_used,
            "structured-merge"
        );

        // A failed replacement extraction must leave all previous images and analysis intact.
        let original_sheet =
            fs::read(&completed.extraction.as_ref().unwrap().contact_sheets[0]).unwrap();
        let invalid_executable = root.join("invalid_ffmpeg.exe");
        fs::write(&invalid_executable, b"not an executable").unwrap();
        let mut invalid_settings = settings.clone();
        invalid_settings.ffmpeg_path = invalid_executable.to_string_lossy().into();
        assert!(run_stage_extract(&store, &invalid_settings, &id, |_| {})
            .await
            .is_err());
        let preserved = store.get_video(&id).unwrap().unwrap();
        assert!(extraction_artifacts_valid(&preserved));
        assert_eq!(
            fs::read(&preserved.extraction.as_ref().unwrap().contact_sheets[0]).unwrap(),
            original_sheet
        );
        assert_eq!(
            serde_json::to_value(&preserved.detail_results).unwrap(),
            serde_json::to_value(&completed.detail_results).unwrap()
        );

        // Validate actual image bytes, rather than merely checking path existence.
        let path = &resumed.detail_results[0].frames[0].path;
        fs::write(path, b"corrupt jpg").unwrap();
        assert!(!detail_artifacts_valid(
            &resumed.detail_results[0],
            &overview.detail_segments[0],
            &settings,
            10.0
        ));
        drop(store);
        let _ = fs::remove_dir_all(root);
    }
}
