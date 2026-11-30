//! End-to-end Coarse-to-Fine video analysis pipeline:
//! Stage 1: Adaptive Frame Picker -> Contact Sheets
//! Stage 2: Pass 1 Overview Vision Model -> Overall Summary + Tags + Detail Segments
//! Stage 3: Pass 2 Targeted Re-Extraction on Detail Segments -> Detail Vision Model
//! Stage 4: Enrich & Merge Detail Findings onto Overall Description -> Save Markdown/JSON

use crate::frame_picker::{
    extract_detail_segment_frames, fmt_clock, resolve_binary, run_overview_extraction,
};
use crate::models::{
    AppSettings, DetailSegment, EnrichedResult, HighlightItem, OverviewResult,
    PipelineProgressEvent, SegmentDetailResult, TimelineEvent, TokenUsage, VideoRecord,
};
use crate::store::{render_markdown_report, AppStore};
use crate::vision_client::{call_vision_model, extract_json_value};
use anyhow::{anyhow, Result};
use chrono::Utc;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::Instant;
use uuid::Uuid;

fn now_iso() -> String {
    Utc::now().to_rfc3339()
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
    callback(PipelineProgressEvent {
        task_id: String::new(), preview_frame_path: None, active_segment: None, stream_chunk: None,
        video_id: video_id.to_string(),
        stage: stage.to_string(),
        progress: progress.clamp(0.0, 1.0),
        message: message.to_string(),
        level: level.to_string(),
        timestamp: now_iso(),
    });
}

fn render_template(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = template.to_string();
    for (k, v) in vars {
        let placeholder = format!("{{{{{}}}}}", k);
        out = out.replace(&placeholder, v);
    }
    out
}

fn json_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn json_f64(v: &Value, key: &str) -> f64 {
    if let Some(n) = v.get(key).and_then(|x| x.as_f64()) {
        return n;
    }
    if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
        if let Ok(n) = s.trim().trim_end_matches('s').parse::<f64>() {
            return n;
        }
        // Parse MM:SS or HH:MM:SS if model output formatted timestamp
        let parts: Vec<f64> = s
            .split(':')
            .filter_map(|p| p.trim().parse::<f64>().ok())
            .collect();
        if parts.len() == 2 {
            return parts[0] * 60.0 + parts[1];
        } else if parts.len() == 3 {
            return parts[0] * 3600.0 + parts[1] * 60.0 + parts[2];
        }
    }
    0.0
}

fn json_string_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_overview_json(
    raw: &str,
    duration: f64,
    fallback_title: &str,
    model_used: String,
    usage: TokenUsage,
    elapsed_ms: u64,
) -> OverviewResult {
    if let Some(v) = extract_json_value(raw) {
        let title = {
            let t = json_str(&v, "title");
            if t.is_empty() {
                fallback_title.to_string()
            } else {
                t
            }
        };
        let overall_summary = {
            let s = json_str(&v, "overall_summary");
            if s.is_empty() {
                raw.trim().to_string()
            } else {
                s
            }
        };
        let tags = json_string_vec(&v, "tags");

        let timeline: Vec<TimelineEvent> = v
            .get("timeline")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let summary = json_str(item, "summary");
                        if summary.is_empty() {
                            return None;
                        }
                        let s0 = json_f64(item, "start_sec").clamp(0.0, duration.max(1.0));
                        let s1 = json_f64(item, "end_sec")
                            .max(s0)
                            .clamp(0.0, duration.max(1.0));
                        Some(TimelineEvent {
                            start_sec: (s0 * 10.0).round() / 10.0,
                            end_sec: (s1 * 10.0).round() / 10.0,
                            summary,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let highlights: Vec<HighlightItem> = v
            .get("highlights")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let title = json_str(item, "title");
                        let reason = json_str(item, "reason");
                        if title.is_empty() && reason.is_empty() {
                            return None;
                        }
                        let s0 = json_f64(item, "start_sec").clamp(0.0, duration.max(1.0));
                        let s1 = json_f64(item, "end_sec")
                            .max(s0)
                            .clamp(0.0, duration.max(1.0));
                        Some(HighlightItem {
                            start_sec: (s0 * 10.0).round() / 10.0,
                            end_sec: (s1 * 10.0).round() / 10.0,
                            title: if title.is_empty() {
                                "精彩瞬间".to_string()
                            } else {
                                title
                            },
                            reason,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut detail_segments: Vec<DetailSegment> = v
            .get("detail_segments")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let s0 = json_f64(item, "start_sec").clamp(0.0, duration.max(1.0));
                        let mut s1 = json_f64(item, "end_sec").clamp(0.0, duration.max(1.0));
                        if s1 <= s0 {
                            s1 = (s0 + 4.0).min(duration.max(1.0));
                        }
                        let label = json_str(item, "label");
                        let reason = json_str(item, "reason");
                        let priority = {
                            let p = json_str(item, "priority").to_ascii_lowercase();
                            if p == "high" || p == "medium" || p == "low" {
                                p
                            } else {
                                "high".to_string()
                            }
                        };
                        Some(DetailSegment {
                            id: Uuid::new_v4().to_string(),
                            start_sec: (s0 * 10.0).round() / 10.0,
                            end_sec: (s1 * 10.0).round() / 10.0,
                            label: if label.is_empty() {
                                format!("细节片段 {}~{}", fmt_clock(s0), fmt_clock(s1))
                            } else {
                                label
                            },
                            reason: if reason.is_empty() {
                                "模型标记为细节密集片段".to_string()
                            } else {
                                reason
                            },
                            priority,
                            enabled: true,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        detail_segments.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        OverviewResult {
            rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
            title,
            overall_summary,
            tags,
            timeline,
            highlights,
            detail_segments,
            raw_response: raw.to_string(),
            model_used,
            usage,
            elapsed_ms,
        }
    } else {
        OverviewResult {
            rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
            title: fallback_title.to_string(),
            overall_summary: raw.trim().to_string(),
            tags: Vec::new(),
            timeline: Vec::new(),
            highlights: Vec::new(),
            detail_segments: Vec::new(),
            raw_response: raw.to_string(),
            model_used,
            usage,
            elapsed_ms,
        }
    }
}

/// Stage 1: Run native Rust adaptive frame picker & contact sheet composer.
pub async fn run_stage_extract<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let mut rec = store
        .get_video(video_id)?
        .ok_or_else(|| anyhow!("未找到视频记录: {}", video_id))?;

    rec.status = "extracting".to_string();
    rec.error_message = None;
    rec.updated_at = now_iso();
    store.upsert_video(&rec)?;

    emit_progress(
        &on_progress,
        video_id,
        "extract",
        0.02,
        &format!("开始自适应抽帧与合成总览大图：{}", rec.filename),
        "info",
    );

    let video_path = rec.file_path.clone();
    let out_dir = rec.output_dir.clone();
    let picker_cfg = settings.picker.clone();
    let ffmpeg_bin = resolve_binary(&settings.ffmpeg_path, "ffmpeg");
    let ffprobe_bin = resolve_binary(&settings.ffprobe_path, "ffprobe");
    let vid_owned = video_id.to_string();
    let cb = on_progress.clone();

    let extract_res = tokio::task::spawn_blocking(move || {
        run_overview_extraction(
            Path::new(&video_path),
            Path::new(&out_dir),
            &picker_cfg,
            &ffmpeg_bin,
            &ffprobe_bin,
            |prog, msg| {
                emit_progress(&cb, &vid_owned, "extract", prog, msg, "info");
            },
        )
    })
    .await?;

    match extract_res {
        Ok((meta, extraction)) => {
            rec.meta = Some(meta);
            rec.extraction = Some(extraction);
            rec.status = "extracted".to_string();
            rec.error_message = None;
            rec.updated_at = now_iso();
            store.upsert_video(&rec)?;
            Ok(rec)
        }
        Err(e) => {
            rec.status = "error".to_string();
            rec.error_message = Some(e.to_string());
            rec.updated_at = now_iso();
            let _ = store.upsert_video(&rec);
            emit_progress(&on_progress, video_id, "extract", 0.0, &e.to_string(), "error");
            Err(e)
        }
    }
}

/// Stage 2: Send all overview contact sheet(s) to the Vision Model -> overall summary + detail segments.
pub async fn run_stage_overview<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let mut rec = store
        .get_video(video_id)?
        .ok_or_else(|| anyhow!("未找到视频记录: {}", video_id))?;

    let extraction = rec
        .extraction
        .clone()
        .ok_or_else(|| anyhow!("请先执行「抽帧与合成大图」阶段"))?;

    if extraction.contact_sheets.is_empty() {
        return Err(anyhow!("未找到合成的总览大图，请重新抽帧"));
    }

    rec.status = "overviewing".to_string();
    rec.error_message = None;
    rec.updated_at = now_iso();
    store.upsert_video(&rec)?;

    let duration = rec.meta.as_ref().map(|m| m.duration).unwrap_or(0.0);

    // Build compact frame index table so model maps every grid cell accurately to exact timestamps
    let frame_index_table = extraction
        .frames
        .iter()
        .map(|f| {
            format!(
                "#{:02} | {} ({:.1}s) | {} | 变化分 {:.2}",
                f.index, f.timecode, f.timestamp, f.kind, f.score
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let sheets_to_send: Vec<String> = if settings.max_overview_sheets_per_call > 0
        && extraction.contact_sheets.len() > settings.max_overview_sheets_per_call
    {
        emit_progress(
            &on_progress,
            video_id,
            "overview",
            0.10,
            &format!(
                "总览图共 {} 张，按设置上限发送前 {} 张（可在设置中调为 0 以发送全部）",
                extraction.contact_sheets.len(),
                settings.max_overview_sheets_per_call
            ),
            "warn",
        );
        extraction
            .contact_sheets
            .iter()
            .take(settings.max_overview_sheets_per_call)
            .cloned()
            .collect()
    } else {
        extraction.contact_sheets.clone()
    };

    let user_prompt = render_template(
        &settings.prompts.overview_user_prompt,
        &[
            ("filename", rec.filename.clone()),
            ("duration_str", fmt_clock(duration)),
            ("duration_sec", format!("{:.1}", duration)),
            ("frame_count", extraction.frames.len().to_string()),
            ("sheet_count", sheets_to_send.len().to_string()),
            ("frame_index_table", frame_index_table),
        ],
    );

    emit_progress(
        &on_progress,
        video_id,
        "overview",
        0.25,
        &format!(
            "正在将 {} 张总览大图发送给视觉模型 ({}) 进行全局总览...",
            sheets_to_send.len(),
            settings.overview_model.model
        ),
        "info",
    );

    let call_res = call_vision_model(
        &settings.overview_model,
        &settings.prompts.overview_system_prompt,
        &user_prompt,
        &sheets_to_send,
        0,
        90,
    )
    .await;

    match call_res {
        Ok(res) => {
            let overview = parse_overview_json(
                &res.content,
                duration,
                &rec.filename,
                res.model_used,
                res.usage,
                res.elapsed_ms,
            );
            emit_progress(
                &on_progress,
                video_id,
                "overview",
                1.0,
                &format!(
                    "总览完成：识别 {} 个标签、{} 个精彩点、挑出 {} 个待细看片段（耗时 {:.1}s，tokens {}）",
                    overview.tags.len(),
                    overview.highlights.len(),
                    overview.detail_segments.len(),
                    overview.elapsed_ms as f64 / 1000.0,
                    overview.usage.total_tokens
                ),
                "info",
            );
            rec.overview = Some(overview);
            rec.status = "overview_done".to_string();
            rec.error_message = None;
            rec.updated_at = now_iso();
            store.upsert_video(&rec)?;
            save_report_files(&rec);
            Ok(rec)
        }
        Err(e) => {
            rec.status = "error".to_string();
            rec.error_message = Some(e.to_string());
            rec.updated_at = now_iso();
            let _ = store.upsert_video(&rec);
            emit_progress(&on_progress, video_id, "overview", 0.0, &e.to_string(), "error");
            Err(e)
        }
    }
}

/// Stage 3 & 4: Re-extract high-density frames on selected detail segments, analyze each with VLM,
/// and merge/enrich the overall video description with fine-grained details.
pub async fn run_stage_detail_and_enrich<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let mut rec = store
        .get_video(video_id)?
        .ok_or_else(|| anyhow!("未找到视频记录: {}", video_id))?;

    let overview = rec
        .overview
        .clone()
        .ok_or_else(|| anyhow!("请先完成第一阶段「模型总览分析」"))?;

    let duration = rec.meta.as_ref().map(|m| m.duration).unwrap_or(0.0);
    let enabled_segments: Vec<DetailSegment> = overview
        .detail_segments
        .iter()
        .filter(|s| s.enabled)
        .take(settings.detail_extraction.max_segments.max(1))
        .cloned()
        .collect();

    if enabled_segments.is_empty() {
        emit_progress(
            &on_progress,
            video_id,
            "detail",
            1.0,
            "没有已启用的细节片段，已直接保留总览描述作为最终结果。",
            "warn",
        );
        rec.enriched = Some(EnrichedResult {
            rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
            enriched_summary: overview.overall_summary.clone(),
            merged_tags: overview.tags.clone(),
            key_takeaways: overview
                .highlights
                .iter()
                .map(|h| format!("{}~{} {}: {}", fmt_clock(h.start_sec), fmt_clock(h.end_sec), h.title, h.reason))
                .collect(),
            raw_response: String::new(),
            model_used: "direct".to_string(),
            usage: TokenUsage::default(),
            elapsed_ms: 0,
        });
        rec.status = "completed".to_string();
        rec.updated_at = now_iso();
        store.upsert_video(&rec)?;
        save_report_files(&rec);
        return Ok(rec);
    }

    rec.status = "detailing".to_string();
    rec.error_message = None;
    rec.updated_at = now_iso();
    store.upsert_video(&rec)?;

    let detail_endpoint = if settings.use_separate_detail_model {
        settings.detail_model.clone()
    } else {
        settings.overview_model.clone()
    };

    let ffmpeg_bin = resolve_binary(&settings.ffmpeg_path, "ffmpeg");
    let detail_root = Path::new(&rec.output_dir).join("detail_segments");
    fs::create_dir_all(&detail_root)?;

    let total_segs = enabled_segments.len();
    let mut detail_results: Vec<SegmentDetailResult> = Vec::with_capacity(total_segs);

    for (idx, seg) in enabled_segments.iter().enumerate() {
        let base_prog = idx as f32 / (total_segs as f32 + 1.0);
        emit_progress(
            &on_progress,
            video_id,
            "detail",
            base_prog,
            &format!(
                "[{}/{}] 正在对片段「{}」({} ~ {}) 二次加密抽帧...",
                idx + 1,
                total_segs,
                seg.label,
                fmt_clock(seg.start_sec),
                fmt_clock(seg.end_sec)
            ),
            "info",
        );

        let video_path = rec.file_path.clone();
        let seg_dir = detail_root.join(format!("seg_{:02}", idx + 1));
        let start_s = seg.start_sec;
        let end_s = seg.end_sec;
        let det_cfg = settings.detail_extraction.clone();
        let ff_bin = ffmpeg_bin.clone();

        let extracted = tokio::task::spawn_blocking(move || {
            extract_detail_segment_frames(
                Path::new(&video_path),
                &seg_dir,
                start_s,
                end_s,
                duration,
                &det_cfg,
                &ff_bin,
            )
        })
        .await?;

        let (padded_start, padded_end, frames, sheets) = match extracted {
            Ok(v) => v,
            Err(e) => {
                emit_progress(
                    &on_progress,
                    video_id,
                    "detail",
                    base_prog,
                    &format!("片段「{}」二次抽帧跳过: {}", seg.label, e),
                    "warn",
                );
                continue;
            }
        };

        let detail_frame_table = frames
            .iter()
            .map(|f| {
                format!(
                    "#{:02} | {} ({:.2}s) | 清晰度 {:.1}",
                    f.index, f.timecode, f.timestamp, f.quality.sharpness
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let user_prompt = render_template(
            &settings.prompts.detail_user_prompt,
            &[
                ("overview_summary", overview.overall_summary.clone()),
                ("segment_label", seg.label.clone()),
                ("segment_start_str", fmt_clock(padded_start)),
                ("segment_end_str", fmt_clock(padded_end)),
                ("segment_start_sec", format!("{:.1}", padded_start)),
                ("segment_end_sec", format!("{:.1}", padded_end)),
                ("segment_reason", seg.reason.clone()),
                ("detail_frame_table", detail_frame_table),
            ],
        );

        let (images_to_send, resize_w) = if settings.detail_extraction.send_mode == "individual" {
            (
                frames.iter().map(|f| f.path.clone()).collect::<Vec<_>>(),
                settings.detail_extraction.individual_max_width,
            )
        } else {
            (sheets.clone(), 0)
        };

        emit_progress(
            &on_progress,
            video_id,
            "detail",
            base_prog + 0.45 / (total_segs as f32 + 1.0),
            &format!(
                "[{}/{}] 已抽出 {} 帧，正送给视觉模型 ({}) 精看细节...",
                idx + 1,
                total_segs,
                frames.len(),
                detail_endpoint.model
            ),
            "info",
        );

        let vlm_res = call_vision_model(
            &detail_endpoint,
            &settings.prompts.detail_system_prompt,
            &user_prompt,
            &images_to_send,
            resize_w,
            settings.detail_extraction.detail_jpeg_quality,
        )
        .await;

        match vlm_res {
            Ok(res) => {
                let (detailed_description, key_details, visible_text, objects, extra_tags) =
                    if let Some(v) = extract_json_value(&res.content) {
                        let desc = {
                            let d = json_str(&v, "detailed_description");
                            if d.is_empty() {
                                res.content.trim().to_string()
                            } else {
                                d
                            }
                        };
                        (
                            desc,
                            json_string_vec(&v, "key_details"),
                            json_string_vec(&v, "visible_text"),
                            json_string_vec(&v, "objects_and_subjects"),
                            json_string_vec(&v, "extra_tags"),
                        )
                    } else {
                        (
                            res.content.trim().to_string(),
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                        )
                    };

                detail_results.push(SegmentDetailResult {
                    rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
                    segment_id: seg.id.clone(),
                    label: seg.label.clone(),
                    start_sec: seg.start_sec,
                    end_sec: seg.end_sec,
                    padded_start_sec: (padded_start * 10.0).round() / 10.0,
                    padded_end_sec: (padded_end * 10.0).round() / 10.0,
                    reason: seg.reason.clone(),
                    frames,
                    contact_sheets: sheets,
                    detailed_description,
                    key_details,
                    visible_text,
                    objects_and_subjects: objects,
                    extra_tags,
                    raw_response: res.content,
                    model_used: res.model_used,
                    usage: res.usage,
                    elapsed_ms: res.elapsed_ms,
                });

                // Persist incremental progress
                rec.detail_results = detail_results.clone();
                rec.updated_at = now_iso();
                store.upsert_video(&rec)?;
            }
            Err(e) => {
                rec.status = "error".to_string();
                rec.error_message = Some(format!("片段「{}」细节精看失败: {}", seg.label, e));
                rec.detail_results = detail_results;
                rec.updated_at = now_iso();
                let _ = store.upsert_video(&rec);
                emit_progress(
                    &on_progress,
                    video_id,
                    "detail",
                    base_prog,
                    &format!("片段「{}」细节精看失败: {}", seg.label, e),
                    "error",
                );
                return Err(e);
            }
        }
    }

    // Stage 4: Merge detail findings onto the original overview description
    rec.status = "enriching".to_string();
    rec.detail_results = detail_results.clone();
    rec.updated_at = now_iso();
    store.upsert_video(&rec)?;

    let detail_findings_text = detail_results
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let mut s = format!(
                "【片段 {}】{}（{} ~ {}）\n细节描述：{}\n",
                i + 1,
                d.label,
                fmt_clock(d.start_sec),
                fmt_clock(d.end_sec),
                d.detailed_description
            );
            if !d.key_details.is_empty() {
                s.push_str(&format!("关键细节：{}\n", d.key_details.join("；")));
            }
            if !d.visible_text.is_empty() {
                s.push_str(&format!("画面文字：{}\n", d.visible_text.join("、")));
            }
            if !d.objects_and_subjects.is_empty() {
                s.push_str(&format!("主体元素：{}\n", d.objects_and_subjects.join("、")));
            }
            s
        })
        .collect::<Vec<_>>()
        .join("\n---\n");

    let enriched = if settings.prompts.use_llm_merge {
        emit_progress(
            &on_progress,
            video_id,
            "enrich",
            0.88,
            "正在将第二阶段高清细节融入原始总体描述，生成增强版报告...",
            "info",
        );

        let merge_prompt = render_template(
            &settings.prompts.merge_user_prompt,
            &[
                ("filename", rec.filename.clone()),
                ("duration_str", fmt_clock(duration)),
                ("overview_summary", overview.overall_summary.clone()),
                ("tags", overview.tags.join("、")),
                ("detail_findings", detail_findings_text.clone()),
            ],
        );

        match call_vision_model(
            &detail_endpoint,
            &settings.prompts.merge_system_prompt,
            &merge_prompt,
            &[],
            0,
            90,
        )
        .await
        {
            Ok(res) => {
                if let Some(v) = extract_json_value(&res.content) {
                    let enriched_summary = {
                        let s = json_str(&v, "enriched_summary");
                        if s.is_empty() {
                            res.content.trim().to_string()
                        } else {
                            s
                        }
                    };
                    let mut merged_tags = json_string_vec(&v, "merged_tags");
                    if merged_tags.is_empty() {
                        merged_tags = merge_tags_dedup(&overview.tags, &detail_results);
                    }
                    let key_takeaways = json_string_vec(&v, "key_takeaways");
                    EnrichedResult {
                        rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
                        enriched_summary,
                        merged_tags,
                        key_takeaways,
                        raw_response: res.content,
                        model_used: res.model_used,
                        usage: res.usage,
                        elapsed_ms: res.elapsed_ms,
                    }
                } else {
                    EnrichedResult {
                        rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
                        enriched_summary: res.content.trim().to_string(),
                        merged_tags: merge_tags_dedup(&overview.tags, &detail_results),
                        key_takeaways: Vec::new(),
                        raw_response: res.content,
                        model_used: res.model_used,
                        usage: res.usage,
                        elapsed_ms: res.elapsed_ms,
                    }
                }
            }
            Err(e) => {
                emit_progress(
                    &on_progress,
                    video_id,
                    "enrich",
                    0.95,
                    &format!("模型融合调用失败，已自动回退为结构化拼接合并：{}", e),
                    "warn",
                );
                fallback_merge(&overview, &detail_results)
            }
        }
    } else {
        fallback_merge(&overview, &detail_results)
    };

    rec.enriched = Some(enriched);
    rec.status = "completed".to_string();
    rec.error_message = None;
    rec.updated_at = now_iso();
    store.upsert_video(&rec)?;
    save_report_files(&rec);

    emit_progress(
        &on_progress,
        video_id,
        "enrich",
        1.0,
        "全流程完成！细节描述已融入总览报告，并导出 report.md / report.json。",
        "info",
    );

    Ok(rec)
}

/// One-click end-to-end pipeline: Extract -> Contact Sheet -> Overview VLM -> Detail Re-Extract & VLM -> Enriched Merge
pub async fn run_full_pipeline<F>(
    store: &AppStore,
    settings: &AppSettings,
    video_id: &str,
    on_progress: F,
) -> Result<VideoRecord>
where
    F: Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static,
{
    let t_all = Instant::now();
    let rec = run_stage_extract(store, settings, video_id, on_progress.clone()).await?;
    let _ = rec;
    let rec = run_stage_overview(store, settings, video_id, on_progress.clone()).await?;
    let final_rec = if settings.auto_run_detail_pass {
        run_stage_detail_and_enrich(store, settings, video_id, on_progress.clone()).await?
    } else {
        rec
    };

    emit_progress(
        &on_progress,
        video_id,
        "done",
        1.0,
        &format!(
            "全部流程执行完毕（总耗时 {:.1}s）",
            t_all.elapsed().as_secs_f64()
        ),
        "info",
    );

    Ok(final_rec)
}

fn merge_tags_dedup(base: &[String], details: &[SegmentDetailResult]) -> Vec<String> {
    let mut out = base.to_vec();
    for d in details {
        for t in &d.extra_tags {
            if !out.contains(t) {
                out.push(t.clone());
            }
        }
    }
    out
}

fn fallback_merge(overview: &OverviewResult, details: &[SegmentDetailResult]) -> EnrichedResult {
    let mut text = overview.overall_summary.clone();
    text.push_str("\n\n【高清细节补充】\n");
    for d in details {
        text.push_str(&format!(
            "\n- **{} ~ {} · {}**：{}\n",
            fmt_clock(d.start_sec),
            fmt_clock(d.end_sec),
            d.label,
            d.detailed_description
        ));
    }
    EnrichedResult {
        rendered_prompt: String::new(), rendered_system_prompt: String::new(), estimated_cost_rmb: 0.0,
        enriched_summary: text,
        merged_tags: merge_tags_dedup(&overview.tags, details),
        key_takeaways: details
            .iter()
            .flat_map(|d| d.key_details.iter().take(2).cloned())
            .collect(),
        raw_response: String::new(),
        model_used: "structured-merge".to_string(),
        usage: TokenUsage::default(),
        elapsed_ms: 0,
    }
}

fn save_report_files(rec: &VideoRecord) {
    let out_dir = Path::new(&rec.output_dir);
    if fs::create_dir_all(out_dir).is_ok() {
        let md = render_markdown_report(rec);
        let _ = fs::write(out_dir.join("report.md"), md);
        if let Ok(json) = serde_json::to_string_pretty(rec) {
            let _ = fs::write(out_dir.join("report.json"), json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AppSettings, VideoRecord};
    use std::process::Command;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let mut content_length: usize = 0;
        let mut header_end: Option<usize> = None;

        loop {
            let n = socket.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_length = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(he) = header_end {
                if buf.len() >= he + content_length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[tokio::test]
    async fn test_end_to_end_coarse_to_fine_pipeline() {
        let ffmpeg = resolve_binary("", "ffmpeg");
        if which::which(&ffmpeg).is_err() && !Path::new(&ffmpeg).exists() {
            eprintln!("Skipping E2E test: ffmpeg not installed");
            return;
        }

        let tmp_root = std::env::temp_dir().join(format!("videoscan_e2e_{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp_root).unwrap();
        let demo_mp4 = tmp_root.join("demo.mp4");

        // Generate a 10-second multi-scene test video with FFmpeg
        let gen = Command::new(&ffmpeg)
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
            .arg(&demo_mp4)
            .status()
            .expect("ffmpeg should run");
        assert!(gen.success() && demo_mp4.exists());

        // Start a local mock OpenAI-compatible Vision HTTP server
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for call_idx in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let req_text = read_http_request(&mut socket).await;

                // Verify images were sent in Pass 1 (overview) and Pass 2 (detail)
                if call_idx < 2 {
                    assert!(
                        req_text.contains("data:image/jpeg;base64,"),
                        "Call {} should contain base64 JPEG image",
                        call_idx
                    );
                }

                let content_json = match call_idx {
                    0 => r#"```json
{
  "title": "多场景色彩与动态测试视频",
  "overall_summary": "视频前半段为静态蓝色背景，中段切换为动态图形测试画面，尾段展示彩色标准测试条。",
  "tags": ["测试素材", "动态画面", "色卡"],
  "timeline": [
    {"start_sec": 0, "end_sec": 3, "summary": "静态蓝色开场"},
    {"start_sec": 3, "end_sec": 7, "summary": "动态几何测试画面"},
    {"start_sec": 7, "end_sec": 10, "summary": "SMPTE 彩色条收尾"}
  ],
  "highlights": [
    {"start_sec": 3.5, "end_sec": 6.5, "title": "高动态图形变化段", "reason": "画面元素与时间戳持续快速变化"}
  ],
  "detail_segments": [
    {"start_sec": 3.5, "end_sec": 6.5, "label": "动态测试图细节段", "reason": "包含快速移动的计时数字和棋盘格细节", "priority": "high"}
  ]
}
```"#,
                    1 => r#"```json
{
  "detailed_description": "高清二次抽帧清晰显示画面中央存在持续递增的白色计时数字与平滑移动的色块，背景为灰白棋盘网格。",
  "key_details": ["中央计时器清晰可读", "边缘移动色块无明显拖影"],
  "visible_text": ["00:04", "00:05"],
  "objects_and_subjects": ["计时器叠加层", "棋盘网格背景"],
  "extra_tags": ["计时器", "棋盘格"]
}
```"#,
                    _ => r#"```json
{
  "enriched_summary": "视频以3秒静态蓝色画面开场；第3至7秒进入高动态测试段，经高清二次抽帧精看可见画面中央带有清晰递增的白色计时器（00:04~00:05）及灰白棋盘格背景上的平滑移动色块；最后3秒切换为标准的 SMPTE 彩色测试条收尾。",
  "merged_tags": ["测试素材", "动态画面", "色卡", "计时器", "棋盘格"],
  "key_takeaways": ["3.5s~6.5s 为动态高信息段", "高清复查确认了画面内计时器数字"]
}
```"#,
                };

                let resp_body = serde_json::json!({
                    "id": format!("chatcmpl-test-{}", call_idx),
                    "model": "mock-vision-v1",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": content_json },
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 100,
                        "completion_tokens": 50,
                        "total_tokens": 150
                    }
                })
                .to_string();

                let http_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(http_resp.as_bytes()).await;
            }
        });

        let store = AppStore::open(&tmp_root).unwrap();
        let mut settings = AppSettings::default();
        settings.workspace_dir = tmp_root.join("out").to_string_lossy().to_string();
        settings.overview_model.base_url = format!("http://{}/v1", addr);
        settings.overview_model.api_key = "test-key".into();
        settings.overview_model.model = "mock-vision-v1".into();
        settings.picker.mode = "custom".into();
        settings.picker.custom_budget = Some(8);
        settings.picker.sample_fps = 2.0;

        let vid_id = Uuid::new_v4().to_string();
        let out_dir = tmp_root.join("out").join("demo");
        let rec = VideoRecord {
            project_id: "default".into(), source_folder: String::new(), edge_hash: String::new(),
            cover_path: String::new(), starred: false, manual_tags: Vec::new(), exported_clips: Vec::new(),
            id: vid_id.clone(),
            file_path: demo_mp4.to_string_lossy().to_string(),
            filename: "demo.mp4".into(),
            output_dir: out_dir.to_string_lossy().to_string(),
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
        store.upsert_video(&rec).unwrap();

        let final_rec = run_full_pipeline(&store, &settings, &vid_id, |_| {})
            .await
            .expect("full coarse-to-fine pipeline should succeed");

        server.await.unwrap();

        assert_eq!(final_rec.status, "completed");
        let ext = final_rec.extraction.as_ref().unwrap();
        assert!(!ext.frames.is_empty());
        assert_eq!(ext.contact_sheets.len(), 1);
        assert!(Path::new(&ext.contact_sheets[0]).exists());

        let ov = final_rec.overview.as_ref().unwrap();
        assert_eq!(ov.title, "多场景色彩与动态测试视频");
        assert_eq!(ov.detail_segments.len(), 1);

        assert_eq!(final_rec.detail_results.len(), 1);
        assert!(!final_rec.detail_results[0].frames.is_empty());
        assert!(!final_rec.detail_results[0].contact_sheets.is_empty());
        assert!(final_rec.detail_results[0].visible_text.contains(&"00:04".to_string()));

        let en = final_rec.enriched.as_ref().unwrap();
        assert!(en.enriched_summary.contains("计时器"));
        assert!(en.merged_tags.contains(&"棋盘格".to_string()));

        // Verify persisted report files and full-text search
        assert!(out_dir.join("report.md").exists());
        assert!(out_dir.join("report.json").exists());
        let search_hits = store.list_videos(Some("棋盘格"), None).unwrap();
        assert_eq!(search_hits.len(), 1);

        let _ = fs::remove_dir_all(&tmp_root);
    }
}
