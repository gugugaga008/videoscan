//! Persisted, stage-aware queue. Local extraction and API requests use independent limits.
use crate::{
    models::{
        BatchDeleteResult, PipelineProgressEvent, QueueSnapshot, QueueTask, ScheduleRule,
        ScheduleRun,
    },
    pipeline,
    store::AppStore,
};
use anyhow::{anyhow, bail, Result};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

struct ActiveTask {
    video_id: String,
    token: CancellationToken,
    // Cancellation requests and completed execution are different signals.
    exited: CancellationToken,
    run_id: Option<String>,
    graceful_stop: CancellationToken,
}

#[derive(Default)]
struct TaskProgress {
    stage: String,
    progress: f64,
    persisted_stage: String,
    persisted_progress: f64,
    last_persisted_at: Option<Instant>,
}

struct DeletionReservations<'a> {
    manager: &'a QueueManager,
    ids: Vec<String>,
}
impl DeletionReservations<'_> {
    fn release(&mut self, id: &str) {
        self.manager.deleting.lock().unwrap().remove(id);
        self.ids.retain(|reserved| reserved != id);
    }
}
impl Drop for DeletionReservations<'_> {
    fn drop(&mut self) {
        let mut deleting = self.manager.deleting.lock().unwrap();
        for id in &self.ids {
            deleting.remove(id);
        }
        drop(deleting);
        self.manager.notify.notify_one();
    }
}

pub struct QueueInstallGuard {
    manager: Arc<QueueManager>,
}
impl Drop for QueueInstallGuard {
    fn drop(&mut self) {
        self.manager.installing.store(false, Ordering::SeqCst);
        self.manager.notify.notify_one();
    }
}

pub struct QueueManager {
    installing: AtomicBool,
    pub store: Arc<AppStore>,
    active: Mutex<HashMap<String, ActiveTask>>,
    deleting: Mutex<HashSet<String>>,
    transitions: Mutex<()>,
    diagnostic_reporter: Mutex<Option<crate::runtime::DiagnosticReporter>>,
    scheduler_notify: Mutex<Option<Arc<Notify>>>,
    scheduled_vlm_slots: Mutex<HashMap<String, Arc<Semaphore>>>,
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
            installing: AtomicBool::new(false),
            store,
            active: Mutex::new(HashMap::new()),
            deleting: Mutex::new(HashSet::new()),
            transitions: Mutex::new(()),
            diagnostic_reporter: Mutex::new(None),
            scheduler_notify: Mutex::new(None),
            scheduled_vlm_slots: Mutex::new(HashMap::new()),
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
            let mut last_failure: Option<(String, Instant)> = None;
            loop {
                // Register before scanning so an enqueue cannot be lost between scan and wait.
                let wake = manager.notify.notified();
                if let Err(cause) = manager.dispatch() {
                    let message = format!("队列派发失败: {cause:#}");
                    if last_failure.as_ref().is_none_or(|(previous, at)| {
                        previous != &message || at.elapsed() >= Duration::from_secs(30)
                    }) {
                        crate::runtime::log(crate::runtime::RuntimeLogEntry {
                            module: "queue".into(),
                            stage: "queue".into(),
                            level: "error".into(),
                            message: message.clone(),
                            ..Default::default()
                        });
                        last_failure = Some((message, Instant::now()));
                    }
                } else {
                    last_failure = None;
                }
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
    pub fn set_scheduler_notify(&self, notify: Arc<Notify>) {
        *self.scheduler_notify.lock().unwrap() = Some(notify);
    }
    fn notify_scheduler(&self) {
        if let Some(notify) = self.scheduler_notify.lock().unwrap().as_ref() {
            notify.notify_one();
        }
    }
    pub(crate) fn enqueue_schedule(
        &self,
        rule: &ScheduleRule,
        key: Option<&str>,
        ends: Option<&str>,
        manual: bool,
    ) -> Result<Option<ScheduleRun>> {
        let lock = self.transitions.lock().unwrap();
        if self.installing.load(Ordering::SeqCst) {
            bail!("正在准备安装更新，暂不能启动定时分析");
        }
        let mut excluded = self.deleting.lock().unwrap().clone();
        excluded.extend(
            self.active
                .lock()
                .unwrap()
                .values()
                .map(|a| a.video_id.clone()),
        );
        let run = self
            .store
            .enqueue_schedule_run(rule, key, ends, manual, &excluded)?;
        drop(lock);
        if let Some(run) = &run {
            crate::scheduler::log_status("info", "已启动定时分析", Some(run));
            self.notify_scheduler();
            self.wake();
        }
        Ok(run)
    }
    fn wind_down_locked(
        &self,
        run: &ScheduleRun,
        status: &str,
        reason: &str,
        hard: bool,
    ) -> Result<ScheduleRun> {
        let stopped = self.store.wind_down_schedule_run(&run.id, status, reason)?;
        for (id, active) in self
            .active
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, a)| a.run_id.as_deref() == Some(run.id.as_str()))
        {
            active.graceful_stop.cancel();
            if hard {
                if let Some(mut task) = self.store.get_queue_task(id)? {
                    task.status = "paused".into();
                    task.last_status_note = Some(reason.into());
                    self.store.update_queue_task(&task)?;
                }
                active.token.cancel();
            }
        }
        if run.status == "running" || run.status != stopped.status {
            crate::scheduler::log_status(
                if hard { "error" } else { "warn" },
                reason,
                Some(&stopped),
            );
            self.notify_scheduler();
        }
        Ok(stopped)
    }
    pub(crate) fn stop_schedule_run(
        &self,
        id: &str,
        status: &str,
        reason: &str,
        hard: bool,
    ) -> Result<ScheduleRun> {
        let lock = self.transitions.lock().unwrap();
        let run = self
            .store
            .get_schedule_run(id)?
            .ok_or_else(|| anyhow!("定时运行不存在"))?;
        if run.ended_at.is_none() {
            self.wind_down_locked(&run, status, reason, hard)?;
        }
        self.reconcile_schedules_locked(chrono::Local::now())?;
        let run = self
            .store
            .get_schedule_run(id)?
            .ok_or_else(|| anyhow!("定时运行不存在"))?;
        drop(lock);
        self.notify_scheduler();
        self.wake();
        Ok(run)
    }
    fn reconcile_schedules_locked(&self, now: chrono::DateTime<chrono::Local>) -> Result<()> {
        for (run, rule) in self.store.active_schedule_runs()? {
            if run.status == "running" {
                if let Some((status, reason, hard)) =
                    crate::scheduler::stop_condition(&rule, &run, now)
                {
                    self.wind_down_locked(&run, status, reason, hard)?;
                }
            } else {
                // Restore the soft barrier after restart as well as for newly claimed workers.
                self.wind_down_locked(&run, &run.status, &run.stop_reason, false)?;
            }
            let live = self
                .active
                .lock()
                .unwrap()
                .values()
                .any(|a| a.run_id.as_deref() == Some(run.id.as_str()));
            self.store.end_schedule_run_if_idle(&run.id, live)?;
            if !live
                && self
                    .store
                    .get_schedule_run(&run.id)?
                    .is_some_and(|r| r.ended_at.is_some())
            {
                self.scheduled_vlm_slots.lock().unwrap().remove(&run.id);
                self.notify_scheduler();
            }
        }
        Ok(())
    }
    pub(crate) fn reconcile_schedules_at(
        &self,
        now: chrono::DateTime<chrono::Local>,
    ) -> Result<()> {
        let _lock = self.transitions.lock().unwrap();
        self.reconcile_schedules_locked(now)
    }
    pub(crate) fn context_for_task(
        &self,
        task: &QueueTask,
        token: CancellationToken,
    ) -> crate::runtime::RuntimeContext {
        let mut context = self.context(token);
        if let Some(limit) = task.override_vlm_workers {
            context.vlm_slots = if let Some(run_id) = crate::scheduler::task_run_id(task) {
                self.scheduled_vlm_slots
                    .lock()
                    .unwrap()
                    .entry(run_id.to_owned())
                    .or_insert_with(|| Arc::new(Semaphore::new(limit.clamp(1, 10))))
                    .clone()
            } else {
                // A detached manual resume has no shared run pool to retain indefinitely.
                Arc::new(Semaphore::new(limit.clamp(1, 10)))
            };
        }
        context
    }
    pub(crate) fn policy_for_task(
        self: &Arc<Self>,
        task: &QueueTask,
    ) -> Result<crate::runtime::TaskPolicy> {
        let routing_override = task
            .routing_override_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| anyhow!("任务专属模型路由 JSON 无效：{e:#}"))?;
        let graceful_stop = self
            .active
            .lock()
            .unwrap()
            .get(&task.id)
            .map(|a| a.graceful_stop.clone())
            .unwrap_or_default();
        let manager = Arc::downgrade(self);
        let task_id = task.id.clone();
        let usage_reporter: crate::runtime::UsageReporter = Arc::new(move |tokens, cost| {
            let manager = manager.upgrade().ok_or_else(|| anyhow!("队列已关闭"))?;
            let lock = manager.transitions.lock().unwrap();
            manager.store.record_task_usage(&task_id, tokens, cost)?;
            manager.reconcile_schedules_locked(chrono::Local::now())?;
            drop(lock);
            manager.notify_scheduler();
            Ok(())
        });
        let manager = Arc::downgrade(self);
        let run_id = crate::scheduler::task_run_id(task).map(str::to_owned);
        let checkpoint: crate::runtime::PhaseCheckpoint = Arc::new(move || {
            if let Some(run_id) = &run_id {
                let manager = manager.upgrade().ok_or_else(|| anyhow!("队列已关闭"))?;
                manager.reconcile_schedules_at(chrono::Local::now())?;
                if manager
                    .store
                    .get_schedule_run(run_id)?
                    .is_none_or(|r| r.status != "running" || r.ended_at.is_some())
                {
                    return Err(crate::runtime::GracefulPause.into());
                }
            }
            Ok(())
        });
        Ok(crate::runtime::TaskPolicy {
            routing_override,
            graceful_stop,
            usage_reporter,
            checkpoint,
        })
    }
    pub fn begin_install(self: &Arc<Self>) -> Result<QueueInstallGuard> {
        let _transition = self.transitions.lock().unwrap();
        if self.installing.swap(true, Ordering::SeqCst) {
            bail!("另一安装操作正在进行");
        }
        Ok(QueueInstallGuard {
            manager: self.clone(),
        })
    }
    pub fn has_active(&self) -> bool {
        !self.active.lock().unwrap().is_empty()
            || self.extract_active.load(Ordering::SeqCst) > 0
            || self.vlm_active.load(Ordering::SeqCst) > 0
    }
    pub fn is_video_running(&self, video_id: &str) -> bool {
        self.active
            .lock()
            .unwrap()
            .values()
            .any(|active| active.video_id == video_id)
    }
    /// Cancels only tasks whose video has no live worker. Running tasks require explicit force.
    pub fn cancel_tasks_for_videos(&self, video_ids: &[String]) -> Result<usize> {
        let transition = self.transitions.lock().unwrap();
        let active_videos: HashSet<_> = self
            .active
            .lock()
            .unwrap()
            .values()
            .map(|active| active.video_id.clone())
            .collect();
        let inactive: Vec<_> = video_ids
            .iter()
            .filter(|id| !active_videos.contains(*id))
            .cloned()
            .collect();
        let changed = self.store.cancel_tasks_for_videos(&inactive, false)?;
        drop(transition);
        self.wake();
        Ok(changed)
    }
    /// Each target is reserved against dispatch/resume before cancelling anything. Waiting and
    /// artifact cleanup hold no queue-wide lock; unrelated videos continue normally.
    pub async fn delete_videos(
        &self,
        ids: &[String],
        delete_artifacts: bool,
        force_cancel_running: bool,
    ) -> BatchDeleteResult {
        let mut result = BatchDeleteResult {
            deleted_ids: Vec::new(),
            skipped_running: Vec::new(),
            failed: Vec::new(),
        };
        let mut reservations = DeletionReservations {
            manager: self,
            ids: Vec::new(),
        };
        let mut pending = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        {
            let _transition = self.transitions.lock().unwrap();
            let mut seen = HashSet::new();
            for id in ids.iter().filter(|id| seen.insert((*id).clone())) {
                if self.deleting.lock().unwrap().contains(id) {
                    result
                        .failed
                        .push((id.clone(), "该视频正在删除，请稍后重试".into()));
                    continue;
                }
                let workers: Vec<_> = self
                    .active
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|active| active.video_id == *id)
                    .map(|active| (active.token.clone(), active.exited.clone()))
                    .collect();
                if !workers.is_empty() && !force_cancel_running {
                    result.skipped_running.push(id.clone());
                    continue;
                }
                self.deleting.lock().unwrap().insert(id.clone());
                reservations.ids.push(id.clone());
                let prepared = self.store.get_video(id).and_then(|video| {
                    if video.is_none() {
                        bail!("视频不存在：{id}");
                    }
                    self.store
                        .cancel_tasks_for_videos(std::slice::from_ref(id), force_cancel_running)
                });
                if let Err(error) = prepared {
                    result.failed.push((id.clone(), format!("{error:#}")));
                    reservations.release(id);
                    continue;
                }
                for (token, _) in &workers {
                    token.cancel();
                }
                pending.push((id.clone(), workers));
            }
        }
        self.wake();
        // Remove idle targets first, even if an earlier target is still stopping.
        pending.sort_by_key(|(_, workers)| !workers.is_empty());
        for (id, workers) in pending {
            if !workers.is_empty()
                && tokio::time::timeout_at(deadline, async {
                    for (_, exited) in &workers {
                        exited.cancelled().await;
                    }
                })
                .await
                .is_err()
            {
                result.failed.push((
                    id.clone(),
                    "停止分析任务超时（最多等待 3 秒），视频已保留，请待任务退出后重试删除".into(),
                ));
                reservations.release(&id);
                continue;
            }
            let store = self.store.clone();
            let deleting_id = id.clone();
            let deleted = tokio::task::spawn_blocking(move || {
                store.delete_video(&deleting_id, delete_artifacts)
            })
            .await;
            match deleted {
                Ok(Ok(())) => result.deleted_ids.push(id.clone()),
                Ok(Err(error)) => result.failed.push((id.clone(), format!("{error:#}"))),
                Err(error) => result
                    .failed
                    .push((id.clone(), format!("删除视频工作线程失败：{error:#}"))),
            }
            reservations.release(&id);
        }
        self.wake();
        result
    }
    /// M8 may register a recorder later; no diagnostics persistence is implemented in M6.
    pub fn set_diagnostic_reporter(&self, reporter: crate::runtime::DiagnosticReporter) {
        *self.diagnostic_reporter.lock().unwrap() = Some(reporter);
    }
    pub fn snapshot(&self) -> Result<QueueSnapshot> {
        let c = self.store.load_settings().concurrency;
        let tasks = self.store.list_queue_tasks()?;
        let mut dedicated = HashMap::<String, usize>::new();
        for task in tasks.iter().filter(|task| task.status == "running") {
            if let (Some(run), Some(limit)) = (
                crate::scheduler::task_run_id(task),
                task.override_vlm_workers,
            ) {
                dedicated
                    .entry(run.to_owned())
                    .or_insert(limit.clamp(1, 10));
            }
        }
        Ok(QueueSnapshot {
            tasks,
            extract_running: self.extract_active.load(Ordering::SeqCst),
            extract_limit: c.max_extract_workers,
            vlm_running: self.vlm_active.load(Ordering::SeqCst),
            vlm_limit: c.max_vlm_workers + dedicated.values().sum::<usize>(),
        })
    }
    pub fn broadcast(&self) {
        let app = self.app.lock().unwrap().clone();
        if let Some(app) = app {
            if let Ok(snapshot) = self.snapshot() {
                let _ = app.emit("queue-updated", snapshot);
            }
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
        if self.installing.load(Ordering::SeqCst) {
            bail!("正在准备安装更新，请稍后加入队列");
        }
        if ids
            .iter()
            .any(|id| self.deleting.lock().unwrap().contains(id))
        {
            bail!("视频正在删除，不能加入分析队列");
        }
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
        if self.installing.load(Ordering::SeqCst) && matches!(action, "resume" | "retry") {
            bail!("正在准备安装更新，暂不能恢复分析任务");
        }
        let mut task = self
            .store
            .get_queue_task(id)?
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
                if let Some(active) = self.active.lock().unwrap().get(id) {
                    active.token.cancel();
                }
            }
            "resume" | "retry" => {
                if self.deleting.lock().unwrap().contains(&task.video_id) {
                    bail!("视频正在删除，不能恢复任务");
                }
                if self.active.lock().unwrap().contains_key(id) {
                    bail!("正在停止任务，请稍后恢复");
                }
                if !["paused", "failed", "cancelled"].contains(&task.status.as_str()) {
                    bail!("仅暂停、失败或取消的任务可以续跑");
                }
                // An explicit resume is a manual action, not a resurrection of a closed run.
                if crate::scheduler::task_run_id(&task).is_some() {
                    task.trigger_source = "manual".into();
                    // An explicit manual resume returns to the shared global limiter;
                    // separate per-task semaphores would silently multiply concurrency.
                    task.override_vlm_workers = None;
                }
                task.status = "queued".into();
                task.retry_count = task
                    .retry_count
                    .checked_add(u32::from(action == "retry"))
                    .ok_or_else(|| anyhow!("重试次数超出范围"))?;
                task.error_message = None;
                task.last_status_note = None;
                task.error_category = None;
                task.error_id = None;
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
        for (task, token) in self.claim_tasks()? {
            let manager = self.clone();
            tauri::async_runtime::spawn(async move {
                manager.execute(task, token).await;
            });
        }
        Ok(())
    }
    pub(crate) fn claim_tasks(&self) -> Result<Vec<(QueueTask, CancellationToken)>> {
        let transition = self.transitions.lock().unwrap();
        self.reconcile_schedules_locked(chrono::Local::now())?;
        if self.installing.load(Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        let tasks = self.store.list_queue_tasks()?;
        let mut active = self.active.lock().unwrap();
        let active_videos: HashSet<_> = active.values().map(|task| task.video_id.clone()).collect();
        let deleting = self.deleting.lock().unwrap().clone();
        let cfg = self.store.load_settings().concurrency;
        let dedicated = tasks
            .iter()
            .filter(|t| t.status == "queued")
            .filter_map(|t| t.override_vlm_workers)
            .max()
            .unwrap_or(0);
        let capacity = cfg.max_extract_workers + cfg.max_vlm_workers + dedicated;
        let mut selected = Vec::new();
        for mut task in tasks.into_iter().filter(|t| t.status == "queued") {
            if let Some(run_id) = crate::scheduler::task_run_id(&task) {
                if self
                    .store
                    .get_schedule_run(run_id)?
                    .is_none_or(|r| r.status != "running" || r.ended_at.is_some())
                {
                    task.status = "paused".into();
                    self.store.update_queue_task(&task)?;
                    continue;
                }
            }
            if active.len() >= capacity {
                break;
            }
            if deleting.contains(&task.video_id)
                || active_videos.contains(&task.video_id)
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
            active.insert(
                task.id.clone(),
                ActiveTask {
                    video_id: task.video_id.clone(),
                    token: token.clone(),
                    exited: CancellationToken::new(),
                    run_id: crate::scheduler::task_run_id(&task).map(str::to_owned),
                    graceful_stop: CancellationToken::new(),
                },
            );
            selected.push((task, token));
        }
        drop(active);
        drop(transition);
        Ok(selected)
    }
    fn emit_progress(&self, event: &PipelineProgressEvent) {
        if let Some(app) = self.app.lock().unwrap().as_ref() {
            let _ = app.emit("pipeline-progress", event);
        }
    }
    fn handle_progress(
        &self,
        task_id: &str,
        state: &Mutex<TaskProgress>,
        mut event: PipelineProgressEvent,
    ) {
        event.task_id = task_id.into();
        self.emit_progress(&event);
        // This must precede every state lock, SQL call and snapshot broadcast, including warnings.
        if event.stream_chunk.is_some() {
            return;
        }
        let mut state = state.lock().unwrap();
        state.stage = event.stage.clone();
        state.progress = (event.progress as f64).clamp(0.0, 1.0);
        let urgent = matches!(event.level.as_str(), "warn" | "error");
        let should_persist = state.persisted_stage != state.stage
            || urgent
            || (state
                .last_persisted_at
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(400))
                && (state.progress - state.persisted_progress).abs() + 1e-6 >= 0.01);
        if !should_persist {
            return;
        }
        let note = urgent.then_some(event.message.as_str());
        let updated = self
            .store
            .update_task_progress(task_id, &state.stage, state.progress, note);
        state.persisted_stage = state.stage.clone();
        state.persisted_progress = state.progress;
        state.last_persisted_at = Some(Instant::now());
        drop(state);
        match updated {
            Ok(true) => self.broadcast(),
            Ok(false) => {} // Paused, completed or deleted rows must never be restored.
            Err(error) => {
                event.level = "error".into();
                event.message = format!("保存队列进度失败：{error:#}");
                self.emit_progress(&event);
            }
        }
    }
    pub(crate) async fn execute(self: Arc<Self>, task: QueueTask, token: CancellationToken) {
        let id = task.id.clone();
        let video_id = task.video_id.clone();
        let state = Arc::new(Mutex::new(TaskProgress {
            stage: task.current_stage.clone(),
            progress: task.progress,
            ..Default::default()
        }));
        let manager = self.clone();
        let progress_state = state.clone();
        let on_progress = move |event: PipelineProgressEvent| {
            manager.handle_progress(&id, &progress_state, event);
        };
        let retry_progress = on_progress.clone();
        let retry_task = task.id.clone();
        let retry_video = video_id.clone();
        let retry_reporter: crate::runtime::RetryReporter = Arc::new(move |notice| {
            let (stage, progress) = {
                let state = state.lock().unwrap();
                (state.stage.clone(), state.progress as f32)
            };
            crate::runtime::log(crate::runtime::RuntimeLogEntry {
                module: "vision_client".into(),
                stage: stage.clone(),
                level: "warn".into(),
                message: notice.message(),
                video_id: Some(retry_video.clone()),
                task_id: Some(retry_task.clone()),
                ..Default::default()
            });
            retry_progress(PipelineProgressEvent {
                task_id: String::new(),
                video_id: retry_video.clone(),
                stage,
                progress,
                message: notice.message(),
                level: "warn".into(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                preview_frame_path: None,
                active_segment: None,
                stream_chunk: None,
            });
        });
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
        let context = self.context_for_task(&task, token.clone());
        let policy = self.policy_for_task(&task);
        let activity_manager = Arc::downgrade(&self);
        let activity: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(manager) = activity_manager.upgrade() {
                manager.broadcast();
            }
        });
        let result = match policy {
            Err(error) => Err(error),
            Ok(policy) => {
                crate::runtime::policy_scope(
                    policy,
                    crate::runtime::activity_scope(
                        activity,
                        crate::runtime::scope(
                            context,
                            crate::runtime::retry_scope(
                                retry_reporter,
                                crate::runtime::restart_scope(
                                    task.current_stage == "restart",
                                    Box::pin(async {
                                        match task.task_kind.as_str() {
                                            "extract" => {
                                                pipeline::run_stage_extract(
                                                    &self.store,
                                                    &settings,
                                                    &video_id,
                                                    on_progress,
                                                )
                                                .await
                                            }
                                            "overview" => {
                                                pipeline::run_stage_overview(
                                                    &self.store,
                                                    &settings,
                                                    &video_id,
                                                    on_progress,
                                                )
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
                                                pipeline::run_full_pipeline(
                                                    &self.store,
                                                    &settings,
                                                    &video_id,
                                                    on_progress,
                                                )
                                                .await
                                            }
                                        }
                                    }),
                                ),
                            ),
                        ),
                    ),
                )
                .await
            }
        };
        if let Err(error) = self.finish_execution(&task, &token, result.as_ref().err()) {
            self.emit_progress(&PipelineProgressEvent {
                task_id: task.id,
                video_id,
                stage: task.current_stage,
                progress: task.progress as f32,
                message: format!("保存任务结束状态失败：{error:#}"),
                level: "error".into(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                preview_frame_path: None,
                active_segment: None,
                stream_chunk: None,
            });
        }
    }
    pub(crate) fn finish_execution(
        &self,
        task: &QueueTask,
        token: &CancellationToken,
        error: Option<&anyhow::Error>,
    ) -> Result<()> {
        let graceful = error.is_some_and(crate::runtime::is_graceful_pause);
        let raw_error = error
            .filter(|_| !graceful)
            .map(|error| format!("{error:#}"));
        let category = if token.is_cancelled() {
            "cancelled"
        } else {
            raw_error
                .as_deref()
                .map(error_category)
                .unwrap_or("unknown")
        };
        let reporter = self.diagnostic_reporter.lock().unwrap().clone();
        let error_id = if !token.is_cancelled() {
            raw_error.as_ref().and_then(|raw_error| {
                reporter
                    .map(|reporter| {
                        let stage = self
                            .store
                            .get_queue_task(&task.id)
                            .ok()
                            .flatten()
                            .map(|task| task.current_stage)
                            .unwrap_or_else(|| task.current_stage.clone());
                        reporter(crate::runtime::TaskFailureNotice {
                            task_id: task.id.clone(),
                            video_id: task.video_id.clone(),
                            stage,
                            error_category: category.into(),
                            raw_error: raw_error.clone(),
                        })
                    })
                    .flatten()
            })
        } else {
            None
        };
        let transition = self.transitions.lock().unwrap();
        let saved = (|| -> Result<()> {
            if let Some(mut current) = self.store.get_queue_task(&task.id)? {
                if current.status == "running" {
                    current.status = if token.is_cancelled() {
                        "cancelled"
                    } else if graceful {
                        "paused"
                    } else if error.is_some() {
                        "failed"
                    } else {
                        "completed"
                    }
                    .into();
                    current.error_message = raw_error.clone();
                    current.error_category =
                        if (!graceful && error.is_some()) || token.is_cancelled() {
                            Some(category.into())
                        } else {
                            None
                        };
                    current.error_id = error_id;
                    if current.status == "completed" {
                        current.progress = 1.0;
                    }
                } else if !matches!(current.status.as_str(), "paused" | "cancelled") {
                    return Ok(());
                }
                current.last_status_note = None;
                if token.is_cancelled() && error.is_some() {
                    current.error_message = raw_error;
                    current.error_category = Some("cancelled".into());
                }
                self.store.finish_queue_task(&current)?;
            }
            Ok(())
        })();
        let active = self.active.lock().unwrap().remove(&task.id);
        let reconciled = self.reconcile_schedules_locked(chrono::Local::now());
        drop(transition);
        // Signal only after the final write, so a forced delete cannot race a stale completion.
        if let Some(active) = active {
            active.exited.cancel();
        }
        self.notify_scheduler();
        self.wake();
        saved.and(reconciled)
    }
}

fn error_category(raw: &str) -> &'static str {
    let raw = raw.to_lowercase();
    if [
        "api key",
        "base url",
        "http 401",
        "http 403",
        "http 404",
        "模型名称",
        "模型不在",
        "供应商不存在",
        "供应商已禁用",
        "选择模型",
        "header",
    ]
    .iter()
    .any(|term| raw.contains(term))
    {
        "config"
    } else if ["ffmpeg", "ffprobe"].iter().any(|term| raw.contains(term)) {
        "ffmpeg"
    } else if ["codec", "解码", "hevc"]
        .iter()
        .any(|term| raw.contains(term))
    {
        "codec"
    } else if ["connect", "dns", "proxy", "tls", "网络"]
        .iter()
        .any(|term| raw.contains(term))
    {
        "network"
    } else if ["http", "模型接口", "模型请求", "模型返回"]
        .iter()
        .any(|term| raw.contains(term))
    {
        "vlm_api"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProjectInput;
    use tokio::sync::oneshot;

    struct TestRoot(std::path::PathBuf);
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    struct Fixture {
        manager: Arc<QueueManager>,
        store: Arc<AppStore>,
        a: String,
        b: String,
        // Drop the live connections before cleaning up on Windows.
        _root: TestRoot,
    }
    fn fixture() -> Fixture {
        let root =
            std::env::temp_dir().join(format!("videoscan_m6_queue_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let store = Arc::new(AppStore::open(&root.join("data")).unwrap());
        let mut ids = Vec::new();
        for name in ["a", "b"] {
            let source = root.join(format!("{name}.mp4"));
            std::fs::write(&source, format!("queue source {name}")).unwrap();
            ids.push(
                store
                    .import_videos(&[source.to_string_lossy().into()], "default", false)
                    .unwrap()
                    .imported
                    .remove(0)
                    .id,
            );
        }
        Fixture {
            manager: QueueManager::new(store.clone()).unwrap(),
            store,
            a: ids.remove(0),
            b: ids.remove(0),
            _root: TestRoot(root),
        }
    }
    #[test]
    fn installer_guard_blocks_new_claims_enqueue_and_resume_and_releases_on_failure() {
        let f = fixture();
        let task = f.manager.enqueue(&[f.a.clone()], "full").unwrap().remove(0);
        let guard = f.manager.begin_install().unwrap();
        assert!(f.manager.claim_tasks().unwrap().is_empty());
        assert!(f.manager.enqueue(&[f.b.clone()], "full").is_err());
        assert!(f.manager.begin_install().is_err());
        f.manager.control(&task.id, "pause").unwrap();
        assert!(f.manager.control(&task.id, "resume").is_err());
        drop(guard);
        f.manager.control(&task.id, "resume").unwrap();
        assert_eq!(f.manager.claim_tasks().unwrap().len(), 1);
    }
    fn claim_a(f: &Fixture) -> (QueueTask, CancellationToken) {
        f.manager.enqueue(&[f.a.clone()], "full").unwrap();
        let mut selected = f.manager.claim_tasks().unwrap();
        assert_eq!(selected.len(), 1);
        selected.remove(0)
    }
    struct CancellationWorker {
        task: QueueTask,
        token: CancellationToken,
        noticed: oneshot::Receiver<()>,
        exit: oneshot::Sender<()>,
        done: tokio::task::JoinHandle<()>,
    }
    /// Use production claims and finalization. The worker really observes cancellation, then
    /// remains alive until allowed to finish its final database write and exit.
    fn cancellation_worker(f: &Fixture) -> CancellationWorker {
        let (task, token) = claim_a(f);
        let mut stale = f.store.get_video(&f.a).unwrap().unwrap();
        let (noticed_tx, noticed) = oneshot::channel();
        let (exit, exit_rx) = oneshot::channel();
        let manager = f.manager.clone();
        let running = task.clone();
        let worker_token = token.clone();
        let done = tokio::spawn(async move {
            crate::runtime::scope(manager.context(worker_token.clone()), async {
                worker_token.cancelled().await;
                noticed_tx.send(()).unwrap();
                exit_rx.await.unwrap();
                stale.status = "cancelled".into();
                manager.store.upsert_video(&stale).unwrap();
                let error = anyhow!("任务已取消").context("模拟工作线程已保存断点并退出");
                manager
                    .finish_execution(&running, &worker_token, Some(&error))
                    .unwrap();
            })
            .await;
        });
        CancellationWorker {
            task,
            token,
            noticed,
            exit,
            done,
        }
    }

    #[tokio::test]
    async fn running_a_does_not_block_moving_and_deleting_b_and_nonforce_skips_only_a() {
        let f = fixture();
        let worker = cancellation_worker(&f);
        f.manager.enqueue(&[f.b.clone()], "full").unwrap();
        let p = f
            .store
            .upsert_project(&ProjectInput {
                name: "移动目标".into(),
                ..Default::default()
            })
            .unwrap();
        f.store
            .move_videos_to_project(&[f.b.clone()], &p.id)
            .unwrap();
        assert_eq!(f.store.get_video(&f.b).unwrap().unwrap().project_id, p.id);
        assert!(f.manager.is_video_running(&f.a));
        assert!(!f.manager.is_video_running(&f.b));
        assert_eq!(
            f.manager
                .cancel_tasks_for_videos(&[f.a.clone(), f.b.clone()])
                .unwrap(),
            1
        );
        assert_eq!(
            f.store
                .get_queue_task(&worker.task.id)
                .unwrap()
                .unwrap()
                .status,
            "running"
        );
        let deleted = f
            .manager
            .delete_videos(&[f.a.clone(), f.b.clone(), f.a.clone()], false, false)
            .await;
        assert_eq!(deleted.deleted_ids, vec![f.b.clone()]);
        assert_eq!(deleted.skipped_running, vec![f.a.clone()]);
        assert!(deleted.failed.is_empty(), "{:?}", deleted.failed);
        assert!(!worker.token.is_cancelled());
        assert!(f.store.get_video(&f.a).unwrap().is_some());
        assert!(f.store.get_video(&f.b).unwrap().is_none());
        f.manager.control(&worker.task.id, "cancel").unwrap();
        worker.noticed.await.unwrap();
        worker.exit.send(()).unwrap();
        worker.done.await.unwrap();
        assert!(!f.manager.is_video_running(&f.a));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_and_dispatch_race_never_deletes_a_newly_claimed_video() {
        let f = fixture();
        let worker = cancellation_worker(&f);
        f.manager.enqueue(&[f.b.clone()], "full").unwrap();
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let deleting = f.manager.clone();
        let deleting_gate = gate.clone();
        let ids = vec![f.b.clone()];
        let deletion = tokio::spawn(async move {
            deleting_gate.wait().await;
            deleting.delete_videos(&ids, false, false).await
        });
        let dispatching = f.manager.clone();
        let dispatch = tokio::spawn(async move {
            gate.wait().await;
            dispatching.claim_tasks().unwrap()
        });
        let result = deletion.await.unwrap();
        let claimed = dispatch.await.unwrap();
        assert!(result.failed.is_empty(), "{:?}", result.failed);
        if let Some((task, token)) = claimed.first() {
            assert_eq!(claimed.len(), 1);
            assert_eq!(task.video_id, f.b);
            assert_eq!(result.skipped_running, vec![f.b.clone()]);
            assert!(result.deleted_ids.is_empty());
            assert!(f.store.get_video(&f.b).unwrap().is_some());
            f.manager.finish_execution(task, token, None).unwrap();
        } else {
            assert_eq!(result.deleted_ids, vec![f.b.clone()]);
            assert!(result.skipped_running.is_empty());
            assert!(f.store.get_video(&f.b).unwrap().is_none());
            assert!(f
                .store
                .list_queue_tasks()
                .unwrap()
                .iter()
                .all(|task| task.video_id != f.b));
        }
        f.manager.control(&worker.task.id, "cancel").unwrap();
        worker.noticed.await.unwrap();
        worker.exit.send(()).unwrap();
        worker.done.await.unwrap();
    }

    #[tokio::test]
    async fn running_worker_snapshot_keeps_new_project_on_video_and_queue_completion() {
        let f = fixture();
        let (task, token) = claim_a(&f);
        let mut stale = f.store.get_video(&f.a).unwrap().unwrap();
        let manager = f.manager.clone();
        let (complete_tx, complete_rx) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let result = tokio::select! {
                _ = token.cancelled() => Err(anyhow!("任务已取消")),
                _ = complete_rx => {
                    stale.status = "completed".into();
                    stale.manual_tags.push("运行中保存的结果".into());
                    manager.store.upsert_video(&stale)
                }
            };
            manager
                .finish_execution(&task, &token, result.as_ref().err())
                .unwrap();
        });
        tokio::task::yield_now().await;
        let p = f
            .store
            .upsert_project(&ProjectInput {
                name: "分析时移动".into(),
                ..Default::default()
            })
            .unwrap();
        f.store
            .move_videos_to_project(&[f.a.clone(), f.b.clone()], &p.id)
            .unwrap();
        assert!(f.manager.is_video_running(&f.a));
        complete_tx.send(()).unwrap();
        worker.await.unwrap();
        let video = f.store.get_video(&f.a).unwrap().unwrap();
        assert_eq!(video.project_id, p.id);
        assert!(video
            .manual_tags
            .iter()
            .any(|tag| tag == "运行中保存的结果"));
        let task = f.store.list_queue_tasks().unwrap().remove(0);
        assert_eq!(task.project_id, p.id);
        assert_eq!(task.status, "completed");
    }

    #[tokio::test]
    async fn forced_delete_waits_for_real_exit_and_leaves_other_videos_dispatchable() {
        let f = fixture();
        let worker = cancellation_worker(&f);
        let stale = f.store.get_video(&f.a).unwrap().unwrap();
        let ids = vec![f.a.clone()];
        let deletion = f.manager.delete_videos(&ids, false, true);
        let observe = async {
            worker.noticed.await.unwrap();
            assert!(worker.token.is_cancelled());
            assert!(f.manager.is_video_running(&f.a));
            assert!(
                f.store.get_video(&f.a).unwrap().is_some(),
                "必须等实际退出才能删除"
            );
            assert!(f.manager.enqueue(&[f.a.clone()], "detail").is_err());
            assert!(f.manager.control(&worker.task.id, "retry").is_err());
            let p = f
                .store
                .upsert_project(&ProjectInput {
                    name: "等待时仍可移动".into(),
                    ..Default::default()
                })
                .unwrap();
            f.store
                .move_videos_to_project(&[f.b.clone()], &p.id)
                .unwrap();
            f.manager.enqueue(&[f.b.clone()], "full").unwrap();
            let selected = f.manager.claim_tasks().unwrap();
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].0.video_id, f.b);
            f.manager
                .finish_execution(&selected[0].0, &selected[0].1, None)
                .unwrap();
            worker.exit.send(()).unwrap();
        };
        let (deleted, _) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(deletion, observe)
        })
        .await
        .unwrap();
        worker.done.await.unwrap();
        assert_eq!(deleted.deleted_ids, ids);
        assert!(deleted.skipped_running.is_empty());
        assert!(deleted.failed.is_empty(), "{:?}", deleted.failed);
        assert!(!f.manager.is_video_running(&f.a));
        assert!(f.store.get_video(&f.a).unwrap().is_none());
        assert!(f.store.get_queue_task(&worker.task.id).unwrap().is_none());
        assert!(
            f.store.upsert_video(&stale).is_err(),
            "过期写回不可复活视频"
        );
        assert!(!f
            .store
            .update_task_progress(&worker.task.id, "detail", 0.9, None)
            .unwrap());
    }

    #[tokio::test]
    async fn forced_delete_timeout_preserves_live_video_but_deletes_idle_batch_member() {
        let f = fixture();
        let worker = cancellation_worker(&f);
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            f.manager
                .delete_videos(&[f.a.clone(), f.b.clone()], false, true),
        )
        .await
        .unwrap();
        worker.noticed.await.unwrap();
        assert!(started.elapsed() >= Duration::from_secs(3));
        assert_eq!(result.deleted_ids, vec![f.b.clone()]);
        assert!(result.skipped_running.is_empty());
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].0, f.a);
        assert!(result.failed[0].1.contains("3 秒"));
        assert!(worker.token.is_cancelled());
        assert!(f.manager.is_video_running(&f.a));
        assert!(f.store.get_video(&f.a).unwrap().is_some());
        assert!(f.store.get_video(&f.b).unwrap().is_none());
        worker.exit.send(()).unwrap();
        worker.done.await.unwrap();
        let retry = f.manager.delete_videos(&[f.a.clone()], false, true).await;
        assert_eq!(retry.deleted_ids, vec![f.a.clone()]);
        assert!(retry.failed.is_empty());
    }

    fn event(
        video_id: &str,
        stage: &str,
        progress: f32,
        level: &str,
        chunk: Option<&str>,
    ) -> PipelineProgressEvent {
        PipelineProgressEvent {
            task_id: String::new(),
            video_id: video_id.into(),
            stage: stage.into(),
            progress,
            message: "实时进度或重试提示".into(),
            level: level.into(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            preview_frame_path: None,
            active_segment: None,
            stream_chunk: chunk.map(str::to_owned),
        }
    }
    #[tokio::test]
    async fn progress_throttles_writes_and_stream_chunks_never_write_even_for_stage_or_warning() {
        let f = fixture();
        let (task, token) = claim_a(&f);
        let conn = rusqlite::Connection::open(f.store.db_path()).unwrap();
        conn.execute_batch("CREATE TABLE progress_writes(task_id TEXT); CREATE TRIGGER audit_progress AFTER UPDATE OF current_stage,progress,last_status_note ON task_queue WHEN OLD.status='running' AND NEW.status='running' BEGIN INSERT INTO progress_writes VALUES(NEW.id); END;").unwrap();
        let writes = || {
            conn.query_row("SELECT count(*) FROM progress_writes", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap()
        };
        let state = Mutex::new(TaskProgress::default());
        f.manager
            .handle_progress(&task.id, &state, event(&f.a, "extract", 0.1, "info", None));
        assert_eq!(writes(), 1);
        state.lock().unwrap().last_persisted_at = Some(Instant::now() + Duration::from_secs(60));
        f.manager
            .handle_progress(&task.id, &state, event(&f.a, "extract", 0.2, "info", None));
        for index in 0..100 {
            f.manager.handle_progress(
                &task.id,
                &state,
                event(
                    &f.a,
                    "enrich",
                    index as f32 / 100.0,
                    "warn",
                    Some("真实流式文本"),
                ),
            );
        }
        assert_eq!(writes(), 1);
        assert_eq!(
            f.store
                .get_queue_task(&task.id)
                .unwrap()
                .unwrap()
                .current_stage,
            "extract"
        );
        state.lock().unwrap().last_persisted_at = Some(Instant::now() - Duration::from_secs(1));
        f.manager.handle_progress(
            &task.id,
            &state,
            event(&f.a, "extract", 0.105, "info", None),
        );
        assert_eq!(writes(), 1, "400ms 后不足 1% 也不可写库");
        f.manager
            .handle_progress(&task.id, &state, event(&f.a, "extract", 0.12, "info", None));
        assert_eq!(writes(), 2);
        f.manager.handle_progress(
            &task.id,
            &state,
            event(&f.a, "overview", 0.12, "info", None),
        );
        assert_eq!(writes(), 3, "阶段变化立即保存");
        f.manager.handle_progress(
            &task.id,
            &state,
            event(&f.a, "overview", 0.12, "warn", None),
        );
        assert_eq!(writes(), 4, "重试告警立即保存");
        assert_eq!(
            f.store
                .get_queue_task(&task.id)
                .unwrap()
                .unwrap()
                .last_status_note
                .as_deref(),
            Some("实时进度或重试提示")
        );
        f.manager.control(&task.id, "pause").unwrap();
        f.manager
            .handle_progress(&task.id, &state, event(&f.a, "detail", 0.9, "error", None));
        assert_eq!(writes(), 4);
        assert_eq!(
            f.store.get_queue_task(&task.id).unwrap().unwrap().status,
            "paused"
        );
        f.manager.finish_execution(&task, &token, None).unwrap();
    }

    #[tokio::test]
    async fn failed_task_keeps_complete_error_causes_and_basic_category() {
        let f = fixture();
        let (task, token) = claim_a(&f);
        let error = anyhow!("connection refused (10061)")
            .context("请求模型接口失败")
            .context("总览分析失败");
        f.manager
            .finish_execution(&task, &token, Some(&error))
            .unwrap();
        let failed = f.store.get_queue_task(&task.id).unwrap().unwrap();
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.error_category.as_deref(), Some("network"));
        let raw = failed.error_message.unwrap();
        assert!(raw.contains("总览分析失败"));
        assert!(raw.contains("请求模型接口失败"));
        assert!(raw.contains("connection refused (10061)"));
        assert!(failed.error_id.is_none());
    }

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
        manager.active.lock().unwrap().insert(
            task.id.clone(),
            ActiveTask {
                video_id: task.video_id.clone(),
                token: token.clone(),
                exited: CancellationToken::new(),
                run_id: None,
                graceful_stop: CancellationToken::new(),
            },
        );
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
