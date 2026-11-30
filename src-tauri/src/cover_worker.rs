//! Independent low-priority cover backfill. Never writes an old VideoRecord over queue state.
use crate::{ffmpeg_installer, frame_picker, models::VideoRecord, store::AppStore};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, Mutex as AsyncMutex};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverUpdate {
    pub video_id: String,
    pub cover_path: String,
}

pub struct CoverWorker {
    store: Arc<AppStore>,
    jobs: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashSet<String>>>,
}

fn missing_cover(record: &VideoRecord) -> bool {
    (record.cover_path.is_empty() || !Path::new(&record.cover_path).is_file())
        && Path::new(&record.file_path).is_file()
}

impl CoverWorker {
    /// Call once at startup; enqueue/backfill can also be used after imports and FFmpeg installation.
    /// Runtime tasks own channels rather than this Arc, so dropping the worker closes its queue.
    pub fn start(store: Arc<AppStore>, app: Option<AppHandle>) -> Arc<Self> {
        let (jobs, rx) = mpsc::unbounded_channel::<String>();
        let rx = Arc::new(AsyncMutex::new(rx));
        let pending = Arc::new(Mutex::new(HashSet::<String>::new()));
        let (updates, mut completed) = mpsc::unbounded_channel::<CoverUpdate>();
        for _ in 0..3 {
            let rx = rx.clone();
            let store = store.clone();
            let pending = pending.clone();
            let updates = updates.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    let Some(id) = rx.lock().await.recv().await else {
                        break;
                    };
                    let work_store = store.clone();
                    let work_id = id.clone();
                    let result = tauri::async_runtime::spawn_blocking(move || {
                        generate_one(&work_store, &work_id)
                    })
                    .await;
                    pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    match result {
                        Ok(Ok(Some(update))) => {
                            let _ = updates.send(update);
                        }
                        Ok(Ok(None)) => {}
                        Ok(Err(error)) => {
                            log_cover_error(Some(&id), format!("封面后台生成失败: {error:#}"))
                        }
                        Err(error) => {
                            log_cover_error(Some(&id), format!("封面后台任务失败: {error:#}"))
                        }
                    }
                }
            });
        }
        drop(updates);
        let event_store = store.clone();
        tauri::async_runtime::spawn(async move {
            let mut batch = Vec::with_capacity(3);
            let mut interval = tokio::time::interval(Duration::from_millis(400));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    update = completed.recv() => match update {
                        Some(update) => {
                            batch.push(update);
                            if batch.len() >= 3 { emit_batch(&event_store, app.as_ref(), &mut batch); }
                        }
                        None => { emit_batch(&event_store, app.as_ref(), &mut batch); break; }
                    },
                    _ = interval.tick() => emit_batch(&event_store, app.as_ref(), &mut batch),
                }
            }
        });
        Arc::new(Self {
            store,
            jobs,
            pending,
        })
    }

    /// Global data migration/cache operations may wait for this pool; unrelated video CRUD must not.
    pub fn has_active(&self) -> bool {
        !self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Deduplicated, nonblocking enqueue; does not consume extraction/VLM permits.
    pub fn enqueue(&self, video_ids: &[String]) -> usize {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut count = 0;
        for id in video_ids {
            if pending.insert(id.clone()) {
                if self.jobs.send(id.clone()).is_ok() {
                    count += 1;
                } else {
                    pending.remove(id);
                }
            }
        }
        count
    }

    /// Run in spawn_blocking when called from IPC; scanning and FFmpeg discovery do filesystem IO.
    /// Missing FFmpeg is an expected startup condition; installing it can trigger this again.
    pub fn backfill_missing_covers(&self) -> Result<usize> {
        let settings = self.store.load_settings();
        if ffmpeg_installer::discover(&settings.ffmpeg_path, &self.store.data_dir(), "ffmpeg")
            .is_none()
        {
            return Ok(0);
        }
        let ids = self
            .store
            .list_videos(None, None)?
            .into_iter()
            .filter(missing_cover)
            .map(|v| v.id)
            .collect::<Vec<_>>();
        Ok(self.enqueue(&ids))
    }
}

fn same_location(left: &VideoRecord, right: &VideoRecord) -> bool {
    left.file_path == right.file_path && left.output_dir == right.output_dir
}

fn generate_one(store: &AppStore, id: &str) -> Result<Option<CoverUpdate>> {
    let data_dir = store.data_dir();
    let Some(record) = store.get_video(id)? else {
        return Ok(None);
    };
    if !missing_cover(&record) {
        return Ok(None);
    }
    let settings = store.load_settings();
    let (ffmpeg, _) = ffmpeg_installer::discover(&settings.ffmpeg_path, &data_dir, "ffmpeg")
        .context("FFmpeg 不可用，安装组件后可重新补全封面")?;
    let output = Path::new(&record.output_dir);
    // A private destination allows a concurrent deletion/migration to discard this job before install.
    let staged = output.join(format!(".cover-worker-{}.jpg", uuid::Uuid::new_v4()));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(staged.clone());
    frame_picker::extract_fast_cover(
        Path::new(&record.file_path),
        &staged,
        record.meta.as_ref().map(|m| m.duration),
        &ffmpeg.to_string_lossy(),
    )?;
    let current = store.get_video(id)?;
    if store.data_dir() != data_dir
        || !current
            .as_ref()
            .is_some_and(|v| same_location(&record, v) && missing_cover(v))
    {
        return Ok(None);
    }
    let cover = output.join("cover.jpg");
    // Preserve an already-created valid cover.jpg from another producer. It is safe to adopt it.
    let installed_by_us = !image::image_dimensions(&cover).is_ok_and(|(w, h)| w > 0 && h > 0);
    if installed_by_us {
        fs::rename(&staged, &cover).context("安装快速封面失败")?;
    }
    let installed_stamp = fs::metadata(&cover)
        .ok()
        .map(|m| (m.len(), m.modified().ok(), m.created().ok()));
    let cover_path = cover.to_string_lossy().to_string();
    // Atomic compare + field-only patch under the store's lock. No upsert, status write, or resurrection.
    if !store.patch_video_cover_if_current(
        id,
        &record.file_path,
        &record.output_dir,
        &cover_path,
    )? {
        if installed_by_us {
            let current = store.get_video(id)?;
            let used = current.as_ref().is_some_and(|v| {
                v.cover_path == cover_path
                    || v.extraction
                        .as_ref()
                        .is_some_and(|e| e.cover_path == cover_path)
            });
            let current_stamp = fs::metadata(&cover)
                .ok()
                .map(|m| (m.len(), m.modified().ok(), m.created().ok()));
            if !used && installed_stamp.is_some() && current_stamp == installed_stamp {
                if let Err(error) = fs::remove_file(&cover) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        return Err(error).context("视频删除/迁移后清理旧封面失败");
                    }
                }
            }
        }
        return Ok(None);
    }
    Ok(Some(CoverUpdate {
        video_id: id.to_owned(),
        cover_path,
    }))
}

fn log_cover_error(video_id: Option<&str>, message: String) {
    crate::runtime::log(crate::runtime::RuntimeLogEntry {
        module: "cover_worker".into(),
        stage: "extract".into(),
        level: "warn".into(),
        message,
        video_id: video_id.map(str::to_owned),
        ..Default::default()
    });
}

fn emit_batch(store: &AppStore, app: Option<&AppHandle>, batch: &mut Vec<CoverUpdate>) {
    if batch.is_empty() {
        return;
    }
    let updates = std::mem::take(batch)
        .into_iter()
        .filter(|update| match store.get_video(&update.video_id) {
            Ok(Some(record)) => {
                record.cover_path == update.cover_path && Path::new(&update.cover_path).is_file()
            }
            Ok(None) => false,
            Err(error) => {
                log_cover_error(None, format!("封面更新校验失败: {error:#}"));
                false
            }
        })
        .collect::<Vec<_>>();
    if !updates.is_empty() {
        if let Some(app) = app {
            if let Err(error) = app.emit("covers-updated", updates) {
                log_cover_error(None, format!("封面事件发送失败: {error:#}"));
            }
        }
    }
}
