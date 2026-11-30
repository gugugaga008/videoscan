pub mod ask_video;
pub mod bitmap_font;
pub mod clip_exporter;
pub mod cover_worker;
pub mod diagnostics;
pub mod ffmpeg_installer;
pub mod frame_picker;
pub mod media_server;
pub mod models;
pub mod pipeline;
pub mod queue_manager;
pub mod runtime;
pub mod scheduler;
pub mod store;
pub mod updater;
pub mod vision_client;

#[cfg(not(test))]
mod desktop {
    use std::collections::HashMap;
    use crate::{
        ask_video, clip_exporter,
        cover_worker::CoverWorker,
        diagnostics::{Diagnostics, ErrorAnalysisReport, ErrorContext, ErrorLogItem},
        ffmpeg_installer, frame_picker,
        media_server::{MediaServer, PlaybackInfo},
        models::*,
        queue_manager::QueueManager,
        scheduler::SchedulerManager,
        store::{render_markdown_report, AppStore},
        updater::{UpdateCheckResult, UpdaterManager},
        vision_client,
    };
    use anyhow::{anyhow, Result};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };
    use tauri::{AppHandle, Emitter, Manager, State};

    pub struct AppState {
        pub store: Arc<AppStore>,
        pub queue: Arc<QueueManager>,
        pub covers: Arc<CoverWorker>,
        pub media: Arc<MediaServer>,
        pub diagnostics: Arc<Diagnostics>,
        pub updater: Arc<UpdaterManager>,
        pub scheduler: Arc<SchedulerManager>,
        /// Live ask-video request cancellation tokens by request id.
        pub ask_tokens: std::sync::Mutex<HashMap<String, tokio_util::sync::CancellationToken>>,
    }
    type Cmd<T> = std::result::Result<T, String>;
    fn diagnostic_result(result: Result<ErrorLogItem>) -> Option<String> {
        match result {
            Ok(item) => Some(item.id),
            Err(cause) => {
                eprintln!(
                    "诊断记录写入失败: {}",
                    crate::diagnostics::sanitize_secrets(&format!("{cause:#}"))
                );
                None
            }
        }
    }
    fn error(e: impl std::fmt::Display) -> String {
        crate::runtime::log(crate::runtime::RuntimeLogEntry {
            module: "ipc".into(),
            stage: "ui".into(),
            level: "error".into(),
            message: format!("{e:#}"),
            ..Default::default()
        });
        crate::diagnostics::sanitize_secrets(&format!("{e:#}"))
    }
    fn video(store: &AppStore, id: &str) -> Result<VideoRecord> {
        store
            .get_video(id)?
            .ok_or_else(|| anyhow!("未找到视频记录"))
    }
    fn update(store: &AppStore, mut record: VideoRecord) -> Cmd<VideoRecord> {
        record.updated_at = chrono::Utc::now().to_rfc3339();
        store.upsert_video(&record).map_err(error)?;
        Ok(record)
    }
    fn idle(state: &AppState) -> Cmd<()> {
        if state.queue.has_active()
            || state.covers.has_active()
            || state.media.has_active()
            || state.updater.has_active()
        {
            Err("请先暂停或完成运行中的任务".into())
        } else {
            Ok(())
        }
    }

    #[tauri::command]
    async fn get_scheduler_status(state: State<'_, AppState>) -> Cmd<SchedulerStatus> {
        let scheduler = state.scheduler.clone();
        tauri::async_runtime::spawn_blocking(move || scheduler.get_status())
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn upsert_schedule_rule(
        state: State<'_, AppState>,
        rule: ScheduleRuleInput,
    ) -> Cmd<ScheduleRule> {
        let scheduler = state.scheduler.clone();
        tauri::async_runtime::spawn_blocking(move || scheduler.upsert_rule(rule))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn toggle_schedule_rule(
        state: State<'_, AppState>,
        rule_id: String,
        enabled: bool,
    ) -> Cmd<ScheduleRule> {
        let scheduler = state.scheduler.clone();
        tauri::async_runtime::spawn_blocking(move || scheduler.toggle_rule(&rule_id, enabled))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn delete_schedule_rule(state: State<'_, AppState>, rule_id: String) -> Cmd<()> {
        let scheduler = state.scheduler.clone();
        tauri::async_runtime::spawn_blocking(move || scheduler.delete_rule(&rule_id))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn trigger_schedule_rule_now(
        state: State<'_, AppState>,
        rule_id: String,
    ) -> Cmd<ScheduleRun> {
        let scheduler = state.scheduler.clone();
        tauri::async_runtime::spawn_blocking(move || scheduler.trigger_now(&rule_id))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn stop_active_schedule_run(
        state: State<'_, AppState>,
        run_id: String,
    ) -> Cmd<ScheduleRun> {
        let scheduler = state.scheduler.clone();
        tauri::async_runtime::spawn_blocking(move || scheduler.stop_run(&run_id))
            .await
            .map_err(error)?
            .map_err(error)
    }

    #[tauri::command]
    async fn get_error_analysis(
        state: State<'_, AppState>,
        days: Option<u32>,
        limit: Option<usize>,
    ) -> Cmd<ErrorAnalysisReport> {
        let diagnostics = state.diagnostics.clone();
        tauri::async_runtime::spawn_blocking(move || diagnostics.get_error_analysis(days, limit))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn get_error(state: State<'_, AppState>, error_id: String) -> Cmd<Option<ErrorLogItem>> {
        let diagnostics = state.diagnostics.clone();
        tauri::async_runtime::spawn_blocking(move || diagnostics.get_error(&error_id))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn clear_error_logs(state: State<'_, AppState>) -> Cmd<usize> {
        let diagnostics = state.diagnostics.clone();
        tauri::async_runtime::spawn_blocking(move || diagnostics.clear_error_logs())
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn report_frontend_error(
        state: State<'_, AppState>,
        stage: String,
        summary: String,
        raw_error: String,
        context_json: Option<String>,
    ) -> Cmd<()> {
        let diagnostics = state.diagnostics.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let context_json = context_json.unwrap_or_else(|| "{}".into());
            let context: serde_json::Value =
                serde_json::from_str(&context_json).unwrap_or_default();
            diagnostics.record(ErrorContext {
                video_id: context
                    .get("videoId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                task_id: context
                    .get("taskId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                module: "frontend".into(),
                stage,
                summary,
                raw_error,
                context_json,
                ..Default::default()
            })
        })
        .await
        .map_err(error)?
        .map_err(error)?;
        Ok(())
    }
    #[tauri::command]
    async fn export_diagnostic_report(
        state: State<'_, AppState>,
        dest_zip_path: String,
        days: u32,
    ) -> Cmd<String> {
        let diagnostics = state.diagnostics.clone();
        tauri::async_runtime::spawn_blocking(move || {
            diagnostics.export_diagnostic_report(Path::new(&dest_zip_path), days)
        })
        .await
        .map_err(error)?
        .map_err(error)
    }
    #[tauri::command]
    async fn check_app_update(
        app: AppHandle,
        state: State<'_, AppState>,
        mirror_mode: Option<String>,
        custom_url: Option<String>,
    ) -> Cmd<UpdateCheckResult> {
        let result = state
            .updater
            .check(mirror_mode, custom_url)
            .await
            .map_err(error)?;
        app.emit("app-update-checked", &result).map_err(error)?;
        Ok(result)
    }
    #[tauri::command]
    async fn download_app_update(
        state: State<'_, AppState>,
        download_url: String,
        version: String,
        expected_sha256: Option<String>,
    ) -> Cmd<String> {
        state
            .updater
            .download(download_url, version, expected_sha256)
            .await
            .map_err(error)
    }
    #[tauri::command]
    fn cancel_app_update_download(state: State<AppState>) -> Cmd<()> {
        state.updater.cancel_download();
        Ok(())
    }
    #[tauri::command]
    async fn install_downloaded_update(
        app: AppHandle,
        state: State<'_, AppState>,
        installer_path: String,
        silent: bool,
        pause_running_tasks: bool,
    ) -> Cmd<()> {
        // Reserve dispatch for the full async verification interval; no scheduler or IPC
        // enqueue may start a newly-paid request between the idle check and process exit.
        let _install_guard = state.queue.begin_install().map_err(error)?;
        if pause_running_tasks {
            for task in state
                .store
                .list_queue_tasks()
                .map_err(error)?
                .into_iter()
                .filter(|t| matches!(t.status.as_str(), "queued" | "running"))
            {
                state.queue.control(&task.id, "pause").map_err(error)?;
            }
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
            while state.queue.has_active() {
                if tokio::time::Instant::now() >= deadline {
                    return Err("分析任务尚未完全停止，已保留当前程序，请稍后再安装".into());
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        }
        if state.queue.has_active() {
            return Err("仍有运行任务，请确认暂停后再安装更新".into());
        }
        let installer = state
            .updater
            .prepare_install(&installer_path)
            .await
            .map_err(error)?;
        installer.spawn_installer(silent).map_err(error)?;
        app.exit(0);
        Ok(())
    }

    #[tauri::command]
    fn get_tool_status(state: State<AppState>) -> Cmd<ToolStatus> {
        Ok(ffmpeg_installer::tool_status(
            &state.store.load_settings(),
            &state.store.data_dir(),
        ))
    }
    #[tauri::command]
    fn get_app_version() -> Cmd<String> {
        Ok(env!("CARGO_PKG_VERSION").into())
    }

    #[tauri::command]
    async fn backfill_missing_covers(state: State<'_, AppState>) -> Cmd<usize> {
        let covers = state.covers.clone();
        tauri::async_runtime::spawn_blocking(move || covers.backfill_missing_covers())
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn get_video_playback_info(
        state: State<'_, AppState>,
        video_id: String,
    ) -> Cmd<PlaybackInfo> {
        let media = state.media.clone();
        tauri::async_runtime::spawn_blocking(move || media.get_video_playback_info(&video_id))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn ensure_preview_proxy(
        state: State<'_, AppState>,
        video_id: String,
    ) -> Cmd<PlaybackInfo> {
        let media = state.media.clone();
        tauri::async_runtime::spawn_blocking(move || media.ensure_preview_proxy(&video_id))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    async fn cancel_preview_proxy(
        state: State<'_, AppState>,
        video_id: String,
    ) -> Cmd<PlaybackInfo> {
        let media = state.media.clone();
        tauri::async_runtime::spawn_blocking(move || media.cancel_preview_proxy(&video_id))
            .await
            .map_err(error)?
            .map_err(error)
    }
    #[tauri::command]
    fn stop_live_stream(state: State<AppState>) -> Cmd<()> {
        state.media.stop_live();
        Ok(())
    }
    #[tauri::command]
    fn get_settings(state: State<AppState>) -> Cmd<AppSettings> {
        Ok(state.store.load_settings())
    }
    #[tauri::command]
    fn save_settings(state: State<AppState>, mut settings: AppSettings) -> Cmd<AppSettings> {
        settings.concurrency.max_extract_workers =
            settings.concurrency.max_extract_workers.clamp(1, 6);
        settings.concurrency.max_vlm_workers = settings.concurrency.max_vlm_workers.clamp(1, 10);
        settings.concurrency.max_retries = settings.concurrency.max_retries.min(5);
        settings.concurrency.request_cooldown_ms =
            settings.concurrency.request_cooldown_ms.min(60_000);
        settings.concurrency.request_jitter_ms = settings.concurrency.request_jitter_ms.min(60_000);
        settings.picker.sheet_cols = settings.picker.sheet_cols.clamp(1, 5);
        settings.picker.sheet_rows = settings.picker.sheet_rows.clamp(1, 6);
        settings.picker.sample_fps = settings.picker.sample_fps.clamp(0.1, 30.0);
        settings.picker.max_samples = settings.picker.max_samples.clamp(1, 72000);
        settings.picker.sheet_cell_width = settings.picker.sheet_cell_width.clamp(120, 1280);
        settings.detail_extraction.target_fps =
            settings.detail_extraction.target_fps.clamp(0.1, 10.0);
        settings.detail_extraction.max_frames_per_segment = settings
            .detail_extraction
            .max_frames_per_segment
            .clamp(1, 100);
        settings.detail_extraction.min_frames_per_segment = settings
            .detail_extraction
            .min_frames_per_segment
            .clamp(1, settings.detail_extraction.max_frames_per_segment);
        settings.detail_extraction.max_segments =
            settings.detail_extraction.max_segments.clamp(1, 30);
        settings.auto_run_detail_pass = settings.concurrency.auto_run_detail_pass;
        settings.prompts.use_llm_merge = settings.model_routing.use_llm_merge;
        settings.storage.data_dir = state.store.data_dir().to_string_lossy().into();
        state.queue.configure(&settings.concurrency);
        state.store.save_settings(&settings).map_err(error)?;
        state.queue.wake();
        Ok(state.store.load_settings())
    }
    #[tauri::command]
    fn get_ffmpeg_mirrors() -> Cmd<Vec<ffmpeg_installer::FfmpegMirror>> {
        Ok(ffmpeg_installer::mirrors(None))
    }
    #[tauri::command]
    async fn probe_ffmpeg_mirrors(
        custom_url: Option<String>,
    ) -> Cmd<Vec<ffmpeg_installer::MirrorProbeResult>> {
        Ok(ffmpeg_installer::probe_mirrors(custom_url.as_deref()).await)
    }
    #[tauri::command]
    async fn install_ffmpeg_from_mirror(
        app: AppHandle,
        state: State<'_, AppState>,
        url: String,
    ) -> Cmd<ToolStatus> {
        idle(&state)?;
        ffmpeg_installer::install(&url, &state.store.data_dir(), move |p| {
            let _ = app.emit("ffmpeg-install-progress", p);
        })
        .await
        .map_err(error)?;
        get_tool_status(state)
    }
    #[tauri::command]
    fn get_storage_stats(state: State<AppState>) -> Cmd<StorageStats> {
        state.store.get_storage_stats().map_err(error)
    }
    #[tauri::command]
    async fn change_data_dir(
        state: State<'_, AppState>,
        new_dir: String,
        migrate: bool,
    ) -> Cmd<ToolStatus> {
        idle(&state)?;
        let store = state.store.clone();
        tauri::async_runtime::spawn_blocking(move || {
            store.change_data_dir(Path::new(&new_dir), migrate)
        })
        .await
        .map_err(error)?
        .map_err(error)?;
        get_tool_status(state)
    }
    #[tauri::command]
    fn cleanup_intermediate_frames(
        state: State<AppState>,
        project_id: Option<String>,
    ) -> Cmd<CleanupResult> {
        idle(&state)?;
        state
            .store
            .cleanup_intermediate_frames(project_id.as_deref())
            .map_err(error)
    }
    #[tauri::command]
    async fn export_data_backup(state: State<'_, AppState>, dest_zip_path: String) -> Cmd<String> {
        idle(&state)?;
        let store = state.store.clone();
        let dest = dest_zip_path.clone();
        tauri::async_runtime::spawn_blocking(move || store.export_data_backup(Path::new(&dest)))
            .await
            .map_err(error)?
            .map_err(error)?;
        Ok(dest_zip_path)
    }

    #[tauri::command]
    fn list_providers(state: State<AppState>) -> Cmd<Vec<ProviderConfig>> {
        state.store.list_providers().map_err(error)
    }
    #[tauri::command]
    fn upsert_provider(state: State<AppState>, provider: ProviderConfig) -> Cmd<ProviderConfig> {
        state.store.upsert_provider(&provider).map_err(error)
    }
    #[tauri::command]
    fn delete_provider(state: State<AppState>, provider_id: String) -> Cmd<()> {
        state.store.delete_provider(&provider_id).map_err(error)
    }
    #[tauri::command]
    async fn fetch_provider_models(
        state: State<'_, AppState>,
        provider: ProviderConfig,
    ) -> Cmd<Vec<String>> {
        let secrets = std::iter::once(provider.api_key.clone())
            .chain(provider.headers.values().cloned())
            .collect::<Vec<_>>();
        state
            .diagnostics
            .remember_secrets(&secrets)
            .map_err(error)?;
        vision_client::fetch_provider_models(&provider)
            .await
            .map_err(|cause| {
                error(anyhow!(crate::diagnostics::sanitize_with_values(
                    &format!("{cause:#}"),
                    &secrets
                )))
            })
    }
    #[tauri::command]
    async fn test_provider_connection(
        state: State<'_, AppState>,
        provider: ProviderConfig,
        model: Option<String>,
    ) -> Cmd<vision_client::ConnectionTestResult> {
        let secrets = std::iter::once(provider.api_key.clone())
            .chain(provider.headers.values().cloned())
            .collect::<Vec<_>>();
        state
            .diagnostics
            .remember_secrets(&secrets)
            .map_err(error)?;
        vision_client::test_provider_connection(&provider, model.as_deref())
            .await
            .map_err(|cause| {
                error(anyhow!(crate::diagnostics::sanitize_with_values(
                    &format!("{cause:#}"),
                    &secrets
                )))
            })
    }
    #[tauri::command]
    async fn test_model_connection(
        state: State<'_, AppState>,
        endpoint: ModelEndpoint,
    ) -> Cmd<String> {
        let secrets = vec![endpoint.api_key.clone()];
        state
            .diagnostics
            .remember_secrets(&secrets)
            .map_err(error)?;
        vision_client::test_model_endpoint(&endpoint)
            .await
            .map_err(|cause| {
                error(anyhow!(crate::diagnostics::sanitize_with_values(
                    &format!("{cause:#}"),
                    &secrets
                )))
            })
    }

    #[tauri::command]
    fn list_projects(state: State<AppState>) -> Cmd<Vec<ProjectSummary>> {
        state.store.list_projects().map_err(error)
    }
    #[tauri::command]
    fn upsert_project(state: State<AppState>, project: ProjectInput) -> Cmd<ProjectRecord> {
        state.store.upsert_project(&project).map_err(error)
    }
    #[tauri::command]
    fn delete_project(
        state: State<AppState>,
        project_id: String,
        move_videos_to: Option<String>,
    ) -> Cmd<()> {
        state
            .store
            .delete_project(&project_id, move_videos_to.as_deref())
            .map_err(error)
    }
    fn import_with_metadata(
        store: &AppStore,
        paths: &[String],
        project_id: &str,
        recursive: bool,
    ) -> Result<ImportResult> {
        let mut result = store.import_videos(paths, project_id, recursive)?;
        let settings = store.load_settings();
        if let Some((probe, _)) =
            ffmpeg_installer::discover(&settings.ffprobe_path, &store.data_dir(), "ffprobe")
        {
            use rayon::prelude::*;
            let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build()?;
            pool.install(|| {
                result
                    .imported
                    .par_iter_mut()
                    .try_for_each(|record| -> Result<()> {
                        if let Ok(meta) = frame_picker::probe_video(
                            Path::new(&record.file_path),
                            &probe.to_string_lossy(),
                        ) {
                            store.patch_video_metadata_if_current(
                                &record.id,
                                &record.file_path,
                                &meta,
                            )?;
                            record.meta = Some(meta);
                        }
                        Ok(())
                    })
            })?;
        }
        Ok(result)
    }
    #[tauri::command]
    async fn import_videos(
        state: State<'_, AppState>,
        paths: Vec<String>,
        project_id: String,
        recursive: bool,
    ) -> Cmd<ImportResult> {
        let store = state.store.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            import_with_metadata(&store, &paths, &project_id, recursive)
        })
        .await
        .map_err(error)?
        .map_err(error)?;
        state.covers.enqueue(
            &result
                .imported
                .iter()
                .chain(&result.relocated)
                .map(|v| v.id.clone())
                .collect::<Vec<_>>(),
        );
        Ok(result)
    }
    #[tauri::command]
    async fn sync_project_folders(
        state: State<'_, AppState>,
        project_id: String,
    ) -> Cmd<ImportResult> {
        let store = state.store.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            let p = store
                .get_project(&project_id)?
                .ok_or_else(|| anyhow!("项目不存在"))?;
            import_with_metadata(&store, &p.linked_folders, &project_id, true)
        })
        .await
        .map_err(error)?
        .map_err(error)?;
        state.covers.enqueue(
            &result
                .imported
                .iter()
                .chain(&result.relocated)
                .map(|v| v.id.clone())
                .collect::<Vec<_>>(),
        );
        Ok(result)
    }
    #[tauri::command]
    fn list_videos(state: State<AppState>, filter: VideoListFilter) -> Cmd<Vec<VideoRecord>> {
        state.store.list_videos_filtered(&filter).map_err(error)
    }
    #[tauri::command]
    fn get_video(state: State<AppState>, video_id: String) -> Cmd<Option<VideoRecord>> {
        state.store.get_video(&video_id).map_err(error)
    }
    #[tauri::command]
    fn move_videos_to_project(
        state: State<AppState>,
        video_ids: Vec<String>,
        project_id: String,
    ) -> Cmd<()> {
        state
            .store
            .move_videos_to_project(&video_ids, &project_id)
            .map_err(error)
    }
    #[tauri::command]
    fn toggle_video_star(
        state: State<AppState>,
        video_id: String,
        starred: bool,
    ) -> Cmd<VideoRecord> {
        let mut r = video(&state.store, &video_id).map_err(error)?;
        r.starred = starred;
        update(&state.store, r)
    }
    #[tauri::command]
    fn set_video_cover(
        state: State<AppState>,
        video_id: String,
        frame_path: String,
    ) -> Cmd<VideoRecord> {
        state
            .store
            .set_video_cover(&video_id, &frame_path)
            .map_err(error)
    }
    #[tauri::command]
    fn update_video_summary(
        state: State<AppState>,
        video_id: String,
        title: String,
        enriched_summary: String,
    ) -> Cmd<VideoRecord> {
        let mut r = video(&state.store, &video_id).map_err(error)?;
        if let Some(o) = r.overview.as_mut() {
            o.title = title;
        }
        if let Some(e) = r.enriched.as_mut() {
            e.enriched_summary = enriched_summary;
        } else if let Some(o) = r.overview.as_mut() {
            o.overall_summary = enriched_summary;
        }
        update(&state.store, r)
    }
    #[tauri::command]
    async fn delete_videos(
        state: State<'_, AppState>,
        video_ids: Vec<String>,
        delete_artifacts: bool,
        force_cancel_running: bool,
    ) -> Cmd<BatchDeleteResult> {
        Ok(state
            .queue
            .delete_videos(&video_ids, delete_artifacts, force_cancel_running)
            .await)
    }
    #[tauri::command]
    async fn delete_video(
        state: State<'_, AppState>,
        video_id: String,
        delete_artifacts: bool,
    ) -> Cmd<()> {
        let result = state
            .queue
            .delete_videos(&[video_id], delete_artifacts, false)
            .await;
        if !result.skipped_running.is_empty() {
            return Err("该视频正在分析中，请先停止任务或使用强制停止后删除".into());
        }
        if let Some((_, reason)) = result.failed.first() {
            return Err(reason.clone());
        }
        Ok(())
    }
    #[tauri::command]
    fn global_search(
        state: State<AppState>,
        query: String,
        scope: String,
    ) -> Cmd<GlobalSearchResult> {
        state.store.global_search(&query, &scope).map_err(error)
    }

    #[tauri::command]
    fn list_tags_summary(
        state: State<AppState>,
        project_id: Option<String>,
        folder: Option<String>,
    ) -> Cmd<Vec<TagStat>> {
        state
            .store
            .list_tags_summary(project_id.as_deref(), folder.as_deref())
            .map_err(error)
    }
    #[tauri::command]
    fn filter_videos_by_tags(
        state: State<AppState>,
        tags: Vec<String>,
        match_mode: String,
        project_id: Option<String>,
        folder: Option<String>,
    ) -> Cmd<Vec<VideoRecord>> {
        state
            .store
            .filter_videos_by_tags(&tags, &match_mode, project_id.as_deref(), folder.as_deref())
            .map_err(error)
    }
    #[tauri::command]
    fn update_video_tags(
        state: State<AppState>,
        video_id: String,
        tags: Vec<String>,
    ) -> Cmd<VideoRecord> {
        state
            .store
            .update_video_tags(&video_id, &tags)
            .map_err(error)
    }
    #[tauri::command]
    fn merge_tags(
        state: State<AppState>,
        source_tags: Vec<String>,
        target_tag: String,
    ) -> Cmd<usize> {
        state
            .store
            .merge_tags(&source_tags, &target_tag)
            .map_err(error)
    }
    #[tauri::command]
    fn rename_tag(state: State<AppState>, old_tag: String, new_tag: String) -> Cmd<usize> {
        state.store.rename_tag(&old_tag, &new_tag).map_err(error)
    }
    #[tauri::command]
    fn delete_tag(state: State<AppState>, target: String) -> Cmd<usize> {
        state.store.delete_tag(&target).map_err(error)
    }

    #[tauri::command]
    fn enqueue_tasks(
        state: State<AppState>,
        video_ids: Vec<String>,
        task_kind: String,
        restart: Option<bool>,
    ) -> Cmd<Vec<QueueTask>> {
        if restart.unwrap_or(false) {
            state
                .queue
                .enqueue_with_restart(&video_ids, &task_kind, true)
                .map_err(error)
        } else {
            state.queue.enqueue(&video_ids, &task_kind).map_err(error)
        }
    }
    #[tauri::command]
    fn list_queue_tasks(state: State<AppState>) -> Cmd<QueueSnapshot> {
        state.queue.snapshot().map_err(error)
    }
    #[tauri::command]
    fn reorder_queue_task(
        state: State<AppState>,
        task_id: String,
        direction: String,
    ) -> Cmd<Vec<QueueTask>> {
        state.queue.reorder(&task_id, &direction).map_err(error)
    }
    #[tauri::command]
    fn pause_queue_task(state: State<AppState>, task_id: String) -> Cmd<QueueTask> {
        state.queue.control(&task_id, "pause").map_err(error)
    }
    #[tauri::command]
    fn resume_queue_task(state: State<AppState>, task_id: String) -> Cmd<QueueTask> {
        state.queue.control(&task_id, "resume").map_err(error)
    }
    #[tauri::command]
    fn cancel_queue_task(state: State<AppState>, task_id: String) -> Cmd<QueueTask> {
        state.queue.control(&task_id, "cancel").map_err(error)
    }
    #[tauri::command]
    fn retry_queue_task(state: State<AppState>, task_id: String) -> Cmd<QueueTask> {
        state.queue.control(&task_id, "retry").map_err(error)
    }
    #[tauri::command]
    fn clear_completed_tasks(state: State<AppState>) -> Cmd<usize> {
        let count = state.store.clear_completed_tasks().map_err(error)?;
        state.queue.broadcast();
        Ok(count)
    }

    #[tauri::command]
    fn update_detail_segments(
        state: State<AppState>,
        video_id: String,
        segments: Vec<DetailSegment>,
    ) -> Cmd<VideoRecord> {
        let mut r = video(&state.store, &video_id).map_err(error)?;
        let duration = r.meta.as_ref().map(|m| m.duration).unwrap_or(f64::MAX);
        for s in &segments {
            if !s.start_sec.is_finite()
                || !s.end_sec.is_finite()
                || s.start_sec < 0.0
                || s.end_sec <= s.start_sec
                || s.end_sec > duration
            {
                return Err("细节片段起止区间超出视频范围".into());
            }
        }
        let overview = r.overview.as_mut().ok_or("请先完成总览分析")?;
        overview.detail_segments = segments;
        // Only changed or explicitly selected segments are reanalyzed; unchanged results remain reusable.
        r.detail_results.retain(|d| {
            overview.detail_segments.iter().any(|s| {
                s.id == d.segment_id
                    && s.start_sec == d.start_sec
                    && s.end_sec == d.end_sec
                    && s.label == d.label
                    && s.reason == d.reason
            })
        });
        update(&state.store, r)
    }
    #[tauri::command]
    async fn export_video_clip(
        state: State<'_, AppState>,
        video_id: String,
        start_sec: f64,
        end_sec: f64,
        label: String,
    ) -> Cmd<ExportedClip> {
        let mut r = video(&state.store, &video_id).map_err(error)?;
        if r.meta.as_ref().is_some_and(|m| end_sec > m.duration + 0.1) {
            return Err("剪出终点超出视频时长".into());
        }
        let settings = state.store.load_settings();
        let ffmpeg =
            ffmpeg_installer::discover(&settings.ffmpeg_path, &state.store.data_dir(), "ffmpeg")
                .ok_or("未找到 FFmpeg")?
                .0;
        let source = r.file_path.clone();
        let out = r.output_dir.clone();
        let clip = tauri::async_runtime::spawn_blocking(move || {
            clip_exporter::export_clip(
                &ffmpeg.to_string_lossy(),
                Path::new(&source),
                Path::new(&out),
                start_sec,
                end_sec,
                &label,
            )
        })
        .await
        .map_err(error)?
        .map_err(error)?;
        r.exported_clips.push(clip.clone());
        update(&state.store, r)?;
        Ok(clip)
    }
    #[tauri::command]
    async fn ask_video(
        app: AppHandle,
        state: State<'_, AppState>,
        video_id: String,
        question: String,
        request_id: String,
    ) -> Cmd<()> {
        if request_id.trim().is_empty() {
            return Err("请求 ID 无效".into());
        }
        let token = tokio_util::sync::CancellationToken::new();
        state
            .ask_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.clone(), token.clone());
        let store = state.store.clone();
        let settings = store.load_settings();
        let app_handle = app.clone();
        let context = state.queue.context(token.clone());
        let result = crate::runtime::scope(
            context,
            ask_video::ask_streaming(
                &store,
                &settings,
                &video_id,
                &question,
                &request_id,
                token,
                move |event| {
                    let _ = app_handle.emit("ask-video-stream", event);
                },
            ),
        )
        .await;
        state
            .ask_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id);
        result.map_err(error)?;
        Ok(())
    }
    #[tauri::command]
    fn cancel_ask_video(state: State<AppState>, request_id: String) -> Cmd<()> {
        if let Some(token) = state
            .ask_tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id)
        {
            token.cancel();
        }
        Ok(())
    }
    #[tauri::command]
    fn list_video_chats(state: State<AppState>, video_id: String) -> Cmd<Vec<ChatMessage>> {
        state.store.list_video_chats(&video_id).map_err(error)
    }
    #[tauri::command]
    fn clear_video_chats(state: State<AppState>, video_id: String) -> Cmd<()> {
        state.store.clear_video_chats(&video_id).map_err(error)
    }
    #[tauri::command]
    fn get_prompt_presets(state: State<AppState>) -> Cmd<Vec<PromptPreset>> {
        state.store.get_prompt_presets().map_err(error)
    }
    #[tauri::command]
    fn save_custom_preset(state: State<AppState>, preset: PromptPreset) -> Cmd<Vec<PromptPreset>> {
        state.store.save_custom_preset(&preset).map_err(error)?;
        get_prompt_presets(state)
    }
    #[tauri::command]
    fn delete_custom_preset(state: State<AppState>, preset_id: String) -> Cmd<Vec<PromptPreset>> {
        state
            .store
            .delete_custom_preset(&preset_id)
            .map_err(error)?;
        get_prompt_presets(state)
    }
    #[tauri::command]
    fn get_markdown_report(state: State<AppState>, video_id: String) -> Cmd<String> {
        Ok(render_markdown_report(
            &video(&state.store, &video_id).map_err(error)?,
        ))
    }
    #[tauri::command]
    fn export_markdown_report(
        state: State<AppState>,
        video_id: String,
        dest_path: String,
    ) -> Cmd<String> {
        fs::write(&dest_path, get_markdown_report(state, video_id)?).map_err(error)?;
        Ok(dest_path)
    }

    #[tauri::command]
    fn export_json_report(
        state: State<AppState>,
        video_id: String,
        dest_path: String,
    ) -> Cmd<String> {
        let record = video(&state.store, &video_id).map_err(error)?;
        fs::write(
            &dest_path,
            serde_json::to_vec_pretty(&record).map_err(error)?,
        )
        .map_err(error)?;
        Ok(dest_path)
    }
    #[tauri::command]
    fn save_frame_image(
        state: State<AppState>,
        video_id: String,
        frame_path: String,
        dest_path: String,
    ) -> Cmd<String> {
        let record = video(&state.store, &video_id).map_err(error)?;
        let source = fs::canonicalize(&frame_path).map_err(error)?;
        let known = record
            .extraction
            .iter()
            .flat_map(|e| e.frames.iter().chain(&e.rejected_frames))
            .chain(record.detail_results.iter().flat_map(|d| d.frames.iter()))
            .any(|frame| fs::canonicalize(&frame.path).ok().as_ref() == Some(&source));
        if !known {
            return Err("仅可保存该视频已抽取的帧".into());
        }
        let dest = PathBuf::from(&dest_path);
        if fs::canonicalize(&dest).ok().as_ref() == Some(&source) {
            return Ok(dest_path);
        }
        fs::copy(&source, &dest).map_err(error)?;
        Ok(dest_path)
    }

    #[cfg_attr(mobile, tauri::mobile_entry_point)]
    pub fn run() {
        tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_opener::init())
            .setup(|app| {
                let root = std::env::var_os("VIDEOSCAN_APP_DATA_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        app.path()
                            .app_data_dir()
                            .unwrap_or_else(|_| PathBuf::from(".videoscan_data"))
                    });
                let store = Arc::new(AppStore::from_bootstrap(&root)?);
                let diagnostics = Diagnostics::new(store.clone(), Some(app.handle().clone()));
                let sink = Arc::downgrade(&diagnostics);
                crate::runtime::set_log_sink(Arc::new(move |entry| {
                    let diagnostics = sink.upgrade()?;
                    if matches!(entry.level.as_str(), "error" | "warn" | "fatal") {
                        diagnostic_result(diagnostics.record(ErrorContext {
                            module: entry.module,
                            level: entry.level,
                            stage: entry.stage,
                            raw_error: entry.message,
                            video_id: entry.video_id,
                            task_id: entry.task_id,
                            context: entry.context,
                            ..Default::default()
                        }))
                    } else {
                        if let Err(cause) = diagnostics.record_message(
                            &entry.module,
                            &entry.level,
                            &entry.message,
                            Some(entry.context),
                        ) {
                            eprintln!(
                                "运行日志写入失败: {}",
                                crate::diagnostics::sanitize_secrets(&format!("{cause:#}"))
                            );
                        }
                        None
                    }
                }));
                let queue = QueueManager::new(store.clone())?;
                let task_diagnostics = Arc::downgrade(&diagnostics);
                queue.set_diagnostic_reporter(Arc::new(move |notice| {
                    let diagnostics = task_diagnostics.upgrade()?;
                    diagnostic_result(diagnostics.record(ErrorContext {
                        module: "queue".into(),
                        stage: notice.stage,
                        raw_error: notice.raw_error,
                        video_id: Some(notice.video_id),
                        task_id: Some(notice.task_id),
                        ..Default::default()
                    }))
                }));
                let scheduler =
                    SchedulerManager::new(store.clone(), queue.clone(), Some(app.handle().clone()));
                let updater = UpdaterManager::new(store.clone(), Some(app.handle().clone()));
                updater.set_error_callback(Some(Arc::new(|message| {
                    crate::runtime::log(crate::runtime::RuntimeLogEntry {
                        module: "updater".into(),
                        stage: "updater".into(),
                        level: "error".into(),
                        message,
                        ..Default::default()
                    });
                })));
                let media = tauri::async_runtime::block_on(MediaServer::start(
                    store.clone(),
                    Some(app.handle().clone()),
                ))?;
                let covers = CoverWorker::start(store.clone(), Some(app.handle().clone()));
                let initial_covers = covers.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(error) = initial_covers.backfill_missing_covers() {
                        eprintln!("启动封面补全失败: {error:#}");
                    }
                });
                app.manage(AppState {
                    store,
                    queue: queue.clone(),
                    covers,
                    media,
                    diagnostics: diagnostics.clone(),
                    updater: updater.clone(),
                    scheduler: scheduler.clone(),
                    ask_tokens: std::sync::Mutex::new(HashMap::new()),
                });
                scheduler.start();
                let _ = diagnostics.record_message(
                    "app",
                    "info",
                    &format!("VideoScan {} 已启动", env!("CARGO_PKG_VERSION")),
                    None,
                );
                use tauri::{
                    menu::{Menu, MenuItem},
                    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
                };
                let show = MenuItem::with_id(app, "show", "打开 VideoScan", true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "quit", "退出 VideoScan", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show, &quit])?;
                let mut tray = TrayIconBuilder::new()
                    .tooltip(format!("VideoScan v{}", env!("CARGO_PKG_VERSION")))
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "show" => {
                            if let Some(w) = app.get_webview_window("main") {
                                let _ = w.show();
                                let _ = w.set_focus();
                            }
                        }
                        "quit" => app.exit(0),
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if matches!(
                            event,
                            TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            }
                        ) {
                            if let Some(w) = tray.app_handle().get_webview_window("main") {
                                let _ = w.show();
                                let _ = w.set_focus();
                            }
                        }
                    });
                if let Some(icon) = app.default_window_icon() {
                    tray = tray.icon(icon.clone());
                }
                tray.build(app)?;
                queue.start(app.handle().clone());
                Ok(())
            })
            .on_window_event(|window, event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if window
                        .state::<AppState>()
                        .store
                        .load_settings()
                        .appearance
                        .close_behavior
                        == "tray"
                    {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            })
            .invoke_handler(tauri::generate_handler![
                get_tool_status,
                get_scheduler_status,
                upsert_schedule_rule,
                toggle_schedule_rule,
                delete_schedule_rule,
                trigger_schedule_rule_now,
                stop_active_schedule_run,
                get_error_analysis,
                get_error,
                clear_error_logs,
                report_frontend_error,
                export_diagnostic_report,
                check_app_update,
                download_app_update,
                cancel_app_update_download,
                install_downloaded_update,
                get_app_version,
                backfill_missing_covers,
                get_video_playback_info,
                ensure_preview_proxy,
                cancel_preview_proxy,
                stop_live_stream,
                get_settings,
                save_settings,
                get_ffmpeg_mirrors,
                probe_ffmpeg_mirrors,
                install_ffmpeg_from_mirror,
                get_storage_stats,
                change_data_dir,
                cleanup_intermediate_frames,
                export_data_backup,
                list_providers,
                upsert_provider,
                delete_provider,
                test_provider_connection,
                fetch_provider_models,
                test_model_connection,
                list_projects,
                upsert_project,
                delete_project,
                import_videos,
                sync_project_folders,
                list_videos,
                get_video,
                move_videos_to_project,
                toggle_video_star,
                set_video_cover,
                update_video_summary,
                delete_video,
                delete_videos,
                global_search,
                list_tags_summary,
                filter_videos_by_tags,
                update_video_tags,
                merge_tags,
                rename_tag,
                delete_tag,
                enqueue_tasks,
                list_queue_tasks,
                reorder_queue_task,
                pause_queue_task,
                resume_queue_task,
                cancel_queue_task,
                retry_queue_task,
                clear_completed_tasks,
                update_detail_segments,
                export_video_clip,
                ask_video,
                cancel_ask_video,
                list_video_chats,
                clear_video_chats,
                get_prompt_presets,
                save_custom_preset,
                delete_custom_preset,
                get_markdown_report,
                export_markdown_report,
                export_json_report,
                save_frame_image
            ])
            .run(tauri::generate_context!())
            .expect("无法启动 VideoScan");
    }
}

#[cfg(not(test))]
pub use desktop::run;
