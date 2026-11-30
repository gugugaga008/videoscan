pub mod bitmap_font;
pub mod runtime;
pub mod queue_manager;
pub mod ffmpeg_installer;
pub mod clip_exporter;
pub mod ask_video;
pub mod frame_picker;
pub mod models;
pub mod pipeline;
pub mod store;
pub mod vision_client;

use crate::frame_picker::{is_video_file, probe_video, resolve_binary};
use crate::models::{
    default_prompt_presets, AppSettings, DetailSegment, ModelEndpoint, PipelineProgressEvent,
    PromptPreset, ToolStatus, VideoRecord,
};
use crate::pipeline::{
    run_full_pipeline, run_stage_detail_and_enrich, run_stage_extract, run_stage_overview,
};
use crate::store::{render_markdown_report, AppStore};
use crate::vision_client::test_model_endpoint;
use chrono::Utc;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;
use walkdir::WalkDir;

pub struct AppState {
    pub store: Arc<AppStore>,
}

fn sanitize_dir_name(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || (c as u32) > 127 {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "video".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn make_progress_emitter(app: AppHandle) -> impl Fn(PipelineProgressEvent) + Send + Sync + Clone + 'static {
    move |ev: PipelineProgressEvent| {
        let _ = app.emit("pipeline-progress", ev);
    }
}

#[tauri::command]
async fn get_tool_status(state: State<'_, AppState>) -> Result<ToolStatus, String> {
    let settings = state.store.load_settings();
    let ffmpeg_path = resolve_binary(&settings.ffmpeg_path, "ffmpeg");
    let ffprobe_path = resolve_binary(&settings.ffprobe_path, "ffprobe");
    let ffmpeg_found = Path::new(&ffmpeg_path).exists() || which::which(&ffmpeg_path).is_ok();
    let ffprobe_found = Path::new(&ffprobe_path).exists() || which::which(&ffprobe_path).is_ok();

    Ok(ToolStatus {
        ffmpeg_version: String::new(), ffprobe_version: String::new(), data_dir: String::new(),
        ffmpeg_found,
        ffmpeg_path,
        ffprobe_found,
        ffprobe_path,
        workspace_dir: settings.workspace_dir,
    })
}

#[tauri::command]
async fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    Ok(state.store.load_settings())
}

#[tauri::command]
async fn save_settings(state: State<'_, AppState>, settings: AppSettings) -> Result<AppSettings, String> {
    let mut s = settings;
    if s.workspace_dir.trim().is_empty() {
        s.workspace_dir = state
            .store
            .default_workspace_dir()
            .to_string_lossy()
            .to_string();
    }
    state
        .store
        .save_settings(&s)
        .map_err(|e| format!("保存设置失败: {}", e))?;
    Ok(s)
}

#[tauri::command]
async fn get_prompt_presets() -> Result<Vec<PromptPreset>, String> {
    Ok(default_prompt_presets())
}

#[tauri::command]
async fn test_model_connection(endpoint: ModelEndpoint) -> Result<String, String> {
    test_model_endpoint(&endpoint)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn import_videos(
    state: State<'_, AppState>,
    paths: Vec<String>,
    recursive: bool,
) -> Result<Vec<VideoRecord>, String> {
    let settings = state.store.load_settings();
    let ffprobe_bin = resolve_binary(&settings.ffprobe_path, "ffprobe");
    let workspace_dir = PathBuf::from(&settings.workspace_dir);
    let _ = fs::create_dir_all(&workspace_dir);

    let mut video_files: Vec<PathBuf> = Vec::new();
    for raw_p in paths {
        let p = PathBuf::from(raw_p);
        if p.is_file() {
            if is_video_file(&p) {
                video_files.push(p);
            }
        } else if p.is_dir() {
            let walker = if recursive {
                WalkDir::new(&p)
            } else {
                WalkDir::new(&p).max_depth(1)
            };
            for entry in walker.into_iter().flatten() {
                let ep = entry.path();
                if is_video_file(ep) {
                    video_files.push(ep.to_path_buf());
                }
            }
        }
    }

    video_files.sort();
    video_files.dedup();

    let mut imported = Vec::new();
    for vf in video_files {
        let abs_path = fs::canonicalize(&vf).unwrap_or(vf.clone());
        let path_str = abs_path
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();

        if let Ok(Some(existing)) = state.store.get_video_by_path(&path_str) {
            imported.push(existing);
            continue;
        }

        let filename = Path::new(&path_str)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "video.mp4".to_string());
        let stem = Path::new(&path_str)
            .file_stem()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "video".to_string());

        let id = Uuid::new_v4().to_string();
        let short_id = &id[..8];
        let out_dir = workspace_dir.join(format!("{}_{}", sanitize_dir_name(&stem), short_id));

        let meta = probe_video(Path::new(&path_str), &ffprobe_bin).ok();
        let now = Utc::now().to_rfc3339();

        let rec = VideoRecord {
            project_id: "default".into(), source_folder: String::new(), edge_hash: String::new(),
            cover_path: String::new(), starred: false, manual_tags: Vec::new(), exported_clips: Vec::new(),
            id,
            file_path: path_str,
            filename,
            output_dir: out_dir.to_string_lossy().to_string(),
            status: "idle".to_string(),
            error_message: None,
            meta,
            extraction: None,
            overview: None,
            detail_results: Vec::new(),
            enriched: None,
            created_at: now.clone(),
            updated_at: now,
        };

        state
            .store
            .upsert_video(&rec)
            .map_err(|e| format!("写入视频记录失败: {}", e))?;
        imported.push(rec);
    }

    Ok(imported)
}

#[tauri::command]
async fn list_videos(
    state: State<'_, AppState>,
    query: Option<String>,
    tag: Option<String>,
) -> Result<Vec<VideoRecord>, String> {
    state
        .store
        .list_videos(query.as_deref(), tag.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_video(
    state: State<'_, AppState>,
    video_id: String,
) -> Result<Option<VideoRecord>, String> {
    state
        .store
        .get_video(&video_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_video(
    state: State<'_, AppState>,
    video_id: String,
    delete_artifacts: bool,
) -> Result<(), String> {
    state
        .store
        .delete_video(&video_id, delete_artifacts)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_detail_segments(
    state: State<'_, AppState>,
    video_id: String,
    segments: Vec<DetailSegment>,
) -> Result<VideoRecord, String> {
    let mut rec = state
        .store
        .get_video(&video_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该视频记录".to_string())?;

    let ov = rec
        .overview
        .as_mut()
        .ok_or_else(|| "请先完成总览阶段后再编辑细节片段".to_string())?;
    ov.detail_segments = segments;
    rec.updated_at = Utc::now().to_rfc3339();
    state
        .store
        .upsert_video(&rec)
        .map_err(|e| e.to_string())?;
    Ok(rec)
}

#[tauri::command]
async fn run_extract_stage(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: String,
) -> Result<VideoRecord, String> {
    let settings = state.store.load_settings();
    let emitter = make_progress_emitter(app);
    run_stage_extract(&state.store, &settings, &video_id, emitter)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_overview_stage(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: String,
) -> Result<VideoRecord, String> {
    let settings = state.store.load_settings();
    let emitter = make_progress_emitter(app);
    run_stage_overview(&state.store, &settings, &video_id, emitter)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_detail_stage(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: String,
) -> Result<VideoRecord, String> {
    let settings = state.store.load_settings();
    let emitter = make_progress_emitter(app);
    run_stage_detail_and_enrich(&state.store, &settings, &video_id, emitter)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_full_workflow(
    app: AppHandle,
    state: State<'_, AppState>,
    video_id: String,
) -> Result<VideoRecord, String> {
    let settings = state.store.load_settings();
    let emitter = make_progress_emitter(app);
    run_full_pipeline(&state.store, &settings, &video_id, emitter)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_batch_workflow(
    app: AppHandle,
    state: State<'_, AppState>,
    video_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let settings = state.store.load_settings();
    let emitter = make_progress_emitter(app);
    let mut completed = Vec::new();
    for vid in video_ids {
        if run_full_pipeline(&state.store, &settings, &vid, emitter.clone())
            .await
            .is_ok()
        {
            completed.push(vid);
        }
    }
    Ok(completed)
}

#[tauri::command]
async fn get_markdown_report(
    state: State<'_, AppState>,
    video_id: String,
) -> Result<String, String> {
    let rec = state
        .store
        .get_video(&video_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该视频记录".to_string())?;
    Ok(render_markdown_report(&rec))
}

#[tauri::command]
async fn export_markdown_report(
    state: State<'_, AppState>,
    video_id: String,
    dest_path: String,
) -> Result<String, String> {
    let rec = state
        .store
        .get_video(&video_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到该视频记录".to_string())?;
    let md = render_markdown_report(&rec);
    fs::write(&dest_path, &md).map_err(|e| format!("写入文件失败: {}", e))?;
    Ok(dest_path)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from(".videoscan_data"));
            let store = AppStore::open(&data_dir).expect("无法初始化 VideoScan 本地数据库");
            app.manage(AppState {
                store: Arc::new(store),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_tool_status,
            get_settings,
            save_settings,
            get_prompt_presets,
            test_model_connection,
            import_videos,
            list_videos,
            get_video,
            delete_video,
            update_detail_segments,
            run_extract_stage,
            run_overview_stage,
            run_detail_stage,
            run_full_workflow,
            run_batch_workflow,
            get_markdown_report,
            export_markdown_report,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VideoScan");
}
