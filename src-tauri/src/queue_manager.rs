//! Persisted, stage-aware queue. Local extraction and API requests use independent limits.
use crate::{
    models::{PipelineProgressEvent, QueueSnapshot, QueueTask},
    pipeline,
    store::AppStore,
};
use anyhow::{anyhow, bail, Result};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

pub struct QueueManager {
    pub store: Arc<AppStore>,
    active: Mutex<HashMap<String, CancellationToken>>,
    transitions: Mutex<()>,
    extract_slots: Arc<Semaphore>,
    vlm_slots: Arc<Semaphore>,
    extract_active: Arc<AtomicUsize>,
    vlm_active: Arc<AtomicUsize>,
    extract_limit: AtomicUsize,
    vlm_limit: AtomicUsize,
    notify: Notify,
    app: Mutex<Option<AppHandle>>,
}
impl QueueManager {
    pub fn new(store: Arc<AppStore>) -> Result<Arc<Self>> {
        store.recover_queue()?;
        let cfg = store.load_settings().concurrency;
        Ok(Arc::new(Self {
            store,
            active: Mutex::new(HashMap::new()),
            transitions: Mutex::new(()),
            extract_slots: Arc::new(Semaphore::new(cfg.max_extract_workers.clamp(1, 6))),
            vlm_slots: Arc::new(Semaphore::new(cfg.max_vlm_workers.clamp(1, 10))),
            extract_active: Arc::new(AtomicUsize::new(0)),
            vlm_active: Arc::new(AtomicUsize::new(0)),
            extract_limit: AtomicUsize::new(cfg.max_extract_workers.clamp(1, 6)),
            vlm_limit: AtomicUsize::new(cfg.max_vlm_workers.clamp(1, 10)),
            notify: Notify::new(),
            app: Mutex::new(None),
        }))
    }
    pub fn start(self: &Arc<Self>, app: AppHandle) {
        *self.app.lock().unwrap() = Some(app);
        let manager = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                // Register before scanning so an enqueue cannot be lost between scan and wait.
                let wake = manager.notify.notified();
                let _ = manager.dispatch();
                tokio::select! {_=wake=>{},_=tokio::time::sleep(std::time::Duration::from_millis(250))=>{}}
            }
        });
    }
    pub fn configure(&self, cfg: &crate::models::ConcurrencySettings) {
        for (slots, limit, new_limit) in [
            (
                &self.extract_slots,
                &self.extract_limit,
                cfg.max_extract_workers.clamp(1, 6),
            ),
            (
                &self.vlm_slots,
                &self.vlm_limit,
                cfg.max_vlm_workers.clamp(1, 10),
            ),
        ] {
            let previous = limit.swap(new_limit, Ordering::SeqCst);
            if new_limit > previous {
                slots.add_permits(new_limit - previous);
            } else if previous > new_limit {
                let remaining = previous - new_limit - slots.forget_permits(previous - new_limit);
                if remaining > 0 {
                    let slots = slots.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Ok(permits) = slots.acquire_many_owned(remaining as u32).await {
                            permits.forget();
                        }
                    });
                }
            }
        }
    }
    pub fn context(&self, token: CancellationToken) -> crate::runtime::RuntimeContext {
        crate::runtime::RuntimeContext {
            token,
            extract_slots: self.extract_slots.clone(),
            vlm_slots: self.vlm_slots.clone(),
            extract_active: self.extract_active.clone(),
            vlm_active: self.vlm_active.clone(),
        }
    }
    pub fn has_active(&self) -> bool {
        !self.active.lock().unwrap().is_empty()
            || self.extract_active.load(Ordering::SeqCst) > 0
            || self.vlm_active.load(Ordering::SeqCst) > 0
    }
    pub fn snapshot(&self) -> Result<QueueSnapshot> {
        let c = self.store.load_settings().concurrency;
        Ok(QueueSnapshot {
            tasks: self.store.list_queue_tasks()?,
            extract_running: self.extract_active.load(Ordering::SeqCst),
            extract_limit: c.max_extract_workers,
            vlm_running: self.vlm_active.load(Ordering::SeqCst),
            vlm_limit: c.max_vlm_workers,
        })
    }
    pub fn broadcast(&self) {
        if let (Some(app), Ok(s)) = (self.app.lock().unwrap().as_ref(), self.snapshot()) {
            let _ = app.emit("queue-updated", s);
        }
    }
    pub fn wake(&self) {
        self.notify.notify_one();
        self.broadcast();
    }
    pub fn enqueue(&self, ids: &[String], kind: &str) -> Result<Vec<QueueTask>> {
        self.enqueue_with_restart(ids, kind, false)
    }
    pub fn enqueue_with_restart(
        &self,
        ids: &[String],
        kind: &str,
        restart: bool,
    ) -> Result<Vec<QueueTask>> {
        if !["full", "extract", "overview", "detail"].contains(&kind) {
            bail!("未知任务类型");
        }
        let transition = self.transitions.lock().unwrap();
        let mut tasks = self.store.enqueue_tasks(ids, kind)?;
        if restart {
            for task in &mut tasks {
                if task.status == "queued" {
                    task.current_stage = "restart".into();
                    self.store.update_queue_task(task)?;
                }
            }
        }
        drop(transition);
        self.wake();
        Ok(tasks)
    }
    pub fn control(&self, id: &str, action: &str) -> Result<QueueTask> {
        let transition = self.transitions.lock().unwrap();
        let mut task = self
            .store
            .list_queue_tasks()?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| anyhow!("任务不存在"))?;
        match action {
            "pause" | "cancel" => {
                if ["completed", "cancelled"].contains(&task.status.as_str()) {
                    bail!("任务已结束");
                }
                task.status = if action == "pause" {
                    "paused"
                } else {
                    "cancelled"
                }
                .into();
                // Persist intent before signalling cancellation, preventing a late success from winning.
                task.updated_at = chrono::Utc::now().to_rfc3339();
                self.store.update_queue_task(&task)?;
                if let Some(token) = self.active.lock().unwrap().get(id) {
                    token.cancel();
                }
            }
            "resume" | "retry" => {
                if self.active.lock().unwrap().contains_key(id) {
                    bail!("正在停止任务，请稍后恢复");
                }
                if !["paused", "failed", "cancelled"].contains(&task.status.as_str()) {
                    bail!("仅暂停、失败或取消的任务可以续跑");
                }
                task.status = "queued".into();
                task.retry_count += u32::from(action == "retry");
                task.error_message = None;
                task.updated_at = chrono::Utc::now().to_rfc3339();
                self.store.update_queue_task(&task)?;
            }
            _ => bail!("未知任务操作"),
        }
        drop(transition);
        self.wake();
        Ok(task)
    }
    pub fn reorder(&self, id: &str, direction: &str) -> Result<Vec<QueueTask>> {
        let list = self.store.reorder_queue_task(id, direction)?;
        self.wake();
        Ok(list)
    }
    fn dispatch(self: &Arc<Self>) -> Result<()> {
        let transition = self.transitions.lock().unwrap();
        let tasks = self.store.list_queue_tasks()?;
        let mut active = self.active.lock().unwrap();
        let active_videos: HashSet<_> = tasks
            .iter()
            .filter(|t| active.contains_key(&t.id))
            .map(|t| t.video_id.clone())
            .collect();
        let cfg = self.store.load_settings().concurrency;
        let capacity = cfg.max_extract_workers + cfg.max_vlm_workers;
        let mut selected = Vec::new();
        for mut task in tasks.into_iter().filter(|t| t.status == "queued") {
            if active.len() >= capacity {
                break;
            }
            if active_videos.contains(&task.video_id)
                || selected
                    .iter()
                    .any(|(t, _): &(QueueTask, CancellationToken)| t.video_id == task.video_id)
            {
                continue;
            }
            let token = CancellationToken::new();
            task.status = "running".into();
            task.updated_at = chrono::Utc::now().to_rfc3339();
            self.store.update_queue_task(&task)?;
            active.insert(task.id.clone(), token.clone());
            selected.push((task, token));
        }
        drop(active);
        drop(transition);
        for (task, token) in selected {
            let manager = self.clone();
            tauri::async_runtime::spawn(async move {
                manager.execute(task, token).await;
            });
        }
        Ok(())
    }
    async fn execute(self: Arc<Self>, task: QueueTask, token: CancellationToken) {
        let id = task.id.clone();
        let video_id = task.video_id.clone();
        let manager = self.clone();
        let on_progress = move |mut event: PipelineProgressEvent| {
            let transition = manager.transitions.lock().unwrap();
            // Update persisted stage and progress only while the task is still running.
            if let Ok(tasks) = manager.store.list_queue_tasks() {
                if let Some(mut task) = tasks
                    .into_iter()
                    .find(|t| t.id == id && t.status == "running")
                {
                    task.current_stage = event.stage.clone();
                    task.progress = event.progress as f64;
                    task.updated_at = chrono::Utc::now().to_rfc3339();
                    let _ = manager.store.update_queue_task(&task);
                }
            }
            drop(transition);
            // Queue task ID is part of the event contract.
            event.task_id = id.clone();
            if let Some(app) = manager.app.lock().unwrap().as_ref() {
                let _ = app.emit("pipeline-progress", event);
            }
            manager.broadcast();
        };
        let mut settings = self.store.load_settings();
        // A project's bound preset is resolved per task, not merely shown as a UI badge.
        if task.project_id != "default" {
            if let Ok(Some(project)) = self.store.get_project(&task.project_id) {
                if let Ok(presets) = self.store.get_prompt_presets() {
                    if let Some(p) = presets
                        .into_iter()
                        .find(|p| p.id == project.default_preset_id)
                    {
                        settings.prompts.active_preset_id = p.id;
                        settings.prompts.overview_system_prompt = p.overview_system_prompt;
                        settings.prompts.overview_user_prompt = p.overview_user_prompt;
                        settings.prompts.detail_system_prompt = p.detail_system_prompt;
                        settings.prompts.detail_user_prompt = p.detail_user_prompt;
                        settings.prompts.merge_system_prompt = p.merge_system_prompt;
                        settings.prompts.merge_user_prompt = p.merge_user_prompt;
                    }
                }
            }
        }
        // Resolve private FFmpeg before handing work to the pipeline.
        let root = self.store.data_dir();
        if let Some((path, _)) =
            crate::ffmpeg_installer::discover(&settings.ffmpeg_path, &root, "ffmpeg")
        {
            settings.ffmpeg_path = path.to_string_lossy().into();
        }
        if let Some((path, _)) =
            crate::ffmpeg_installer::discover(&settings.ffprobe_path, &root, "ffprobe")
        {
            settings.ffprobe_path = path.to_string_lossy().into();
        }
        let context = crate::runtime::RuntimeContext {
            token: token.clone(),
            extract_slots: self.extract_slots.clone(),
            vlm_slots: self.vlm_slots.clone(),
            extract_active: self.extract_active.clone(),
            vlm_active: self.vlm_active.clone(),
        };
        let result = crate::runtime::scope(
            context,
            crate::runtime::restart_scope(task.current_stage == "restart", async {
                match task.task_kind.as_str() {
                    "extract" => {
                        pipeline::run_stage_extract(&self.store, &settings, &video_id, on_progress)
                            .await
                    }
                    "overview" => {
                        pipeline::run_stage_overview(&self.store, &settings, &video_id, on_progress)
                            .await
                    }
                    "detail" => {
                        pipeline::run_stage_detail_and_enrich(
                            &self.store,
                            &settings,
                            &video_id,
                            on_progress,
                        )
                        .await
                    }
                    _ => {
                        pipeline::run_full_pipeline(&self.store, &settings, &video_id, on_progress)
                            .await
                    }
                }
            }),
        )
        .await;
        let transition = self.transitions.lock().unwrap();
        if let Ok(tasks) = self.store.list_queue_tasks() {
            if let Some(mut current) = tasks.into_iter().find(|t| t.id == task.id) {
                if current.status == "running" {
                    current.status = if result.is_ok() {
                        "completed"
                    } else if token.is_cancelled() {
                        "cancelled"
                    } else {
                        "failed"
                    }
                    .into();
                    current.error_message = result.err().map(|e| e.to_string());
                    if current.status == "completed" {
                        current.progress = 1.0;
                    }
                    current.updated_at = chrono::Utc::now().to_rfc3339();
                    let _ = self.store.update_queue_task(&current);
                }
            }
        }
        self.active.lock().unwrap().remove(&task.id);
        drop(transition);
        self.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pause_cancels_running_token_and_resume_preserves_checkpoint() {
        let root = std::env::temp_dir().join(format!("videoscan_queue_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("demo.mp4");
        std::fs::write(&source, b"queue fixture").unwrap();
        let store = Arc::new(AppStore::open(&root.join("data")).unwrap());
        let imported = store
            .import_videos(&[source.to_string_lossy().into()], "default", false)
            .unwrap();
        let video_id = imported.imported[0].id.clone();
        let manager = QueueManager::new(store.clone()).unwrap();
        let task = manager
            .enqueue_with_restart(&[video_id], "full", true)
            .unwrap()
            .remove(0);
        assert_eq!(task.current_stage, "restart");
        assert_eq!(
            store
                .get_queue_task(&task.id)
                .unwrap()
                .unwrap()
                .current_stage,
            "restart"
        );
        let mut running = task.clone();
        running.status = "running".into();
        running.current_stage = "detail".into();
        running.progress = 0.6;
        store.update_queue_task(&running).unwrap();
        let token = CancellationToken::new();
        manager
            .active
            .lock()
            .unwrap()
            .insert(task.id.clone(), token.clone());
        let paused = manager.control(&task.id, "pause").unwrap();
        assert!(token.is_cancelled());
        assert_eq!(paused.status, "paused");
        assert_eq!(paused.current_stage, "detail");
        assert_eq!(paused.progress, 0.6);
        assert!(
            manager.control(&task.id, "resume").is_err(),
            "不能在尚未停止时恢复同一视频"
        );
        manager.active.lock().unwrap().remove(&task.id);
        let resumed = manager.control(&task.id, "resume").unwrap();
        assert_eq!(resumed.status, "queued");
        assert_eq!(resumed.current_stage, "detail");
        let cancelled = manager.control(&task.id, "cancel").unwrap();
        assert_eq!(cancelled.status, "cancelled");
        let retried = manager.control(&task.id, "retry").unwrap();
        assert_eq!(retried.retry_count, 1);
        assert_eq!(retried.current_stage, "detail");
        drop(manager);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
