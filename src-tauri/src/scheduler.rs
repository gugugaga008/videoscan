//! Persistent local-time windows and run-scoped scheduling. QueueManager owns the atomic
//! dispatch barrier; time/budget stops never cancel an in-flight, already-paid request.
use crate::{models::*, queue_manager::QueueManager, runtime, store::AppStore};
use anyhow::{anyhow, ensure, Context, Result};
use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone, Timelike,
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;

pub use crate::models::{ScheduleRule, ScheduleRuleInput, ScheduleRun, SchedulerStatus};

pub(crate) fn task_run_id(task: &QueueTask) -> Option<&str> {
    task.trigger_source
        .strip_prefix("schedule:")?
        .rsplit_once(':')
        .map(|(_, run)| run)
}

pub(crate) fn minutes(time: &str) -> Result<u32> {
    ensure!(
        time.len() == 5
            && time.as_bytes()[2] == b':'
            && time
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit()),
        "时间须为 HH:MM"
    );
    let hour: u32 = time[..2].parse()?;
    let minute: u32 = time[3..].parse()?;
    ensure!(hour < 24 && minute < 60, "时间超出 00:00–23:59");
    Ok(hour * 60 + minute)
}

/// The early-morning part belongs to yesterday, including Sunday -> Monday.
pub fn is_in_window(rule: &ScheduleRule, weekday: u32, now_min: u32) -> bool {
    let (Ok(start), Ok(end)) = (minutes(&rule.start_time), minutes(&rule.end_time)) else {
        return false;
    };
    if !(1..=7).contains(&weekday) || now_min >= 1440 {
        return false;
    }
    if start < end {
        rule.days_of_week.contains(&weekday) && now_min >= start && now_min < end
    } else if start > end {
        (now_min >= start && rule.days_of_week.contains(&weekday))
            || (now_min < end
                && rule
                    .days_of_week
                    .contains(&(if weekday == 1 { 7 } else { weekday - 1 })))
    } else {
        false
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Window {
    pub key: String,
    pub ends_at: DateTime<Local>,
}
fn local_boundary(date: NaiveDate, min: u32, end: bool) -> Option<DateTime<Local>> {
    let naive = date.and_hms_opt(min / 60, min % 60, 0)?;
    let local = Local.from_local_datetime(&naive);
    if end {
        local.latest()
    } else {
        local.earliest()
    }
}
pub(crate) fn window_at(rule: &ScheduleRule, now: DateTime<Local>) -> Option<Window> {
    let start = minutes(&rule.start_time).ok()?;
    let end = minutes(&rule.end_time).ok()?;
    let now_min = now.hour() * 60 + now.minute();
    if !is_in_window(rule, now.weekday().number_from_monday(), now_min) {
        return None;
    }
    let mut date = now.date_naive();
    if start > end && now_min < end {
        date = date.pred_opt()?;
    }
    let end_date = if start > end { date.succ_opt()? } else { date };
    let ends_at = local_boundary(end_date, end, true)?;
    Some(Window {
        key: format!("{}:{}:{}", date, rule.start_time, rule.end_time),
        ends_at,
    })
}

pub(crate) fn budget_reached(rule: &ScheduleRule, run: &ScheduleRun) -> bool {
    (rule.max_videos_per_run > 0 && run.videos_completed >= rule.max_videos_per_run)
        || (rule.max_tokens_per_run > 0 && run.tokens_used >= rule.max_tokens_per_run)
        || (rule.max_cost_rmb_per_run > 0.0 && run.estimated_cost_rmb >= rule.max_cost_rmb_per_run)
}
pub(crate) fn stop_condition(
    rule: &ScheduleRule,
    run: &ScheduleRun,
    now: DateTime<Local>,
) -> Option<(&'static str, &'static str, bool)> {
    if rule.consecutive_fail_limit > 0 && run.consecutive_fails >= rule.consecutive_fail_limit {
        Some((
            "tripped_circuit_breaker",
            "连续失败达到阈值，已熔断本次定时任务",
            true,
        ))
    } else if budget_reached(rule, run) {
        Some((
            "paused_budget",
            "达到本次视频数、Token 或费用预算上限，已停止新请求并保存断点",
            false,
        ))
    } else if !run.manual_trigger
        && run.window_ends_at.as_ref().is_some_and(|end| {
            DateTime::parse_from_rfc3339(end)
                .map(|end| now >= end)
                .unwrap_or(true)
        })
    {
        Some((
            "paused_window_end",
            "定时时间窗口已结束，当前付费调用完成后保存断点暂停",
            false,
        ))
    } else {
        None
    }
}

fn validate_input(store: &AppStore, input: &ScheduleRuleInput) -> Result<()> {
    ensure!(
        !input.name.trim().is_empty() && input.name.chars().count() <= 120,
        "规则名称不能为空且不能超过 120 字"
    );
    ensure!(
        minutes(&input.start_time)? != minutes(&input.end_time)?,
        "开始和结束时间不能相同（不支持全天窗口）"
    );
    ensure!(
        !input.days_of_week.is_empty() && input.days_of_week.iter().all(|d| (1..=7).contains(d)),
        "请选择有效星期（周一=1，周日=7）"
    );
    ensure!(
        matches!(input.scope_kind.as_str(), "all" | "project" | "folder"),
        "未知定时分析范围"
    );
    match input.scope_kind.as_str() {
        "project" => ensure!(
            store.get_project(&input.scope_value)?.is_some(),
            "定时项目不存在"
        ),
        "folder" => ensure!(Path::new(&input.scope_value).is_dir(), "定时目录不存在"),
        _ => {}
    }
    ensure!(
        matches!(
            input.sort_order.as_str(),
            "newest_first" | "oldest_first" | "shortest_first" | "failed_first"
        ),
        "未知候选排序方式"
    );
    ensure!(
        input
            .override_vlm_workers
            .is_none_or(|n| (1..=10).contains(&n)),
        "专属模型并发数须为 1–10"
    );
    ensure!(
        input.max_videos_per_run <= i64::MAX as u64
            && input.max_tokens_per_run <= i64::MAX as u64
            && input.max_cost_rmb_per_run.is_finite()
            && input.max_cost_rmb_per_run >= 0.0,
        "预算必须为非负有限数，整数预算不得超出 SQLite 范围"
    );
    for route in [
        &input.override_routing.overview,
        &input.override_routing.detail,
        &input.override_routing.merge,
        &input.override_routing.ask,
    ] {
        ensure!(
            route.temperature.is_finite()
                && (0.0..=2.0).contains(&route.temperature)
                && route.max_tokens > 0
                && matches!(
                    route.image_detail.as_str(),
                    "auto" | "low" | "high" | "text"
                ),
            "专属模型路由参数无效"
        );
        if input.override_model_enabled {
            store.resolve_route(route).context("定时专属模型路由无效")?;
        }
    }
    Ok(())
}

pub struct SchedulerManager {
    store: Arc<AppStore>,
    queue: Arc<QueueManager>,
    app: Option<AppHandle>,
    notify: Arc<Notify>,
    transitions: Mutex<()>,
    started: AtomicBool,
}
impl SchedulerManager {
    pub fn new(
        store: Arc<AppStore>,
        queue: Arc<QueueManager>,
        app: Option<AppHandle>,
    ) -> Arc<Self> {
        let notify = Arc::new(Notify::new());
        queue.set_scheduler_notify(notify.clone());
        Arc::new(Self {
            store,
            queue,
            app,
            notify,
            transitions: Mutex::new(()),
            started: AtomicBool::new(false),
        })
    }
    pub fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(self);
        let notify = self.notify.clone();
        tauri::async_runtime::spawn(async move {
            let mut last_error: Option<(String, Instant)> = None;
            loop {
                let wake = notify.notified();
                let Some(manager) = weak.upgrade() else {
                    break;
                };
                match manager.tick_at(Local::now()) {
                    Ok(()) => {
                        last_error = None;
                    }
                    Err(error) => {
                        let message = format!("定时调度失败：{error:#}");
                        if last_error.as_ref().is_none_or(|(old, at)| {
                            old != &message || at.elapsed() >= Duration::from_secs(30)
                        }) {
                            log_status("error", &message, None);
                            last_error = Some((message, Instant::now()));
                        }
                    }
                }
                drop(manager);
                tokio::select! { _ = wake => {}, _ = tokio::time::sleep(Duration::from_secs(30)) => {} }
            }
        });
    }
    pub fn get_status(&self) -> Result<SchedulerStatus> {
        let rules = self.store.list_schedule_rules()?;
        let active_run = self
            .store
            .active_schedule_runs()?
            .into_iter()
            .next()
            .map(|(run, _)| run);
        let now = Local::now();
        let mut next: Option<(DateTime<Local>, String)> = None;
        for rule in rules.iter().filter(|r| r.enabled) {
            if let Some(window) = window_at(rule, now) {
                if !self.store.schedule_window_used(&rule.id, &window.key)? && active_run.is_none()
                {
                    if next.as_ref().is_none_or(|(at, _)| now < *at) {
                        next = Some((now, rule.name.clone()));
                    }
                    continue;
                }
            }
            let start = minutes(&rule.start_time)?;
            for offset in 0..=8 {
                let date = now.date_naive() + ChronoDuration::days(offset);
                if !rule
                    .days_of_week
                    .contains(&date.weekday().number_from_monday())
                {
                    continue;
                }
                let Some(at) = local_boundary(date, start, false).filter(|at| *at > now) else {
                    continue;
                };
                if next.as_ref().is_none_or(|(old, _)| at < *old) {
                    next = Some((at, rule.name.clone()));
                }
                break;
            }
        }
        let remaining_window_sec = active_run
            .as_ref()
            .filter(|r| !r.manual_trigger)
            .and_then(|r| r.window_ends_at.as_ref())
            .and_then(|end| DateTime::parse_from_rfc3339(end).ok())
            .map(|end| (end.timestamp() - now.timestamp()).max(0) as u64);
        Ok(SchedulerStatus {
            enabled_rule_count: rules.iter().filter(|r| r.enabled).count(),
            active_run,
            next_trigger_at: next.as_ref().map(|(at, _)| at.to_rfc3339()),
            next_rule_name: next.map(|(_, name)| name),
            remaining_window_sec,
            rules,
            recent_runs: self.store.list_schedule_runs(20)?,
        })
    }
    fn changed(&self) -> Result<()> {
        self.notify.notify_one();
        if let Some(app) = &self.app {
            app.emit("scheduler-updated", self.get_status()?)
                .context("发送定时状态事件失败")?;
        }
        Ok(())
    }
    pub fn upsert_rule(&self, input: ScheduleRuleInput) -> Result<ScheduleRule> {
        validate_input(&self.store, &input)?;
        let lock = self.transitions.lock().unwrap();
        let id = input
            .id
            .clone()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let previous = self.store.get_schedule_rule(&id)?;
        if previous.is_some() {
            self.stop_rule_runs(&id, "规则已修改，当前调用完成后暂停")?;
        }
        let mut days = input.days_of_week;
        days.sort_unstable();
        days.dedup();
        let at = chrono::Utc::now().to_rfc3339();
        let rule = ScheduleRule {
            id,
            name: input.name.trim().into(),
            enabled: input.enabled,
            start_time: input.start_time,
            end_time: input.end_time,
            days_of_week: days,
            scope_kind: input.scope_kind,
            scope_value: input.scope_value,
            sort_order: input.sort_order,
            include_failed: input.include_failed,
            override_model_enabled: input.override_model_enabled,
            override_routing: input.override_routing,
            override_vlm_workers: input.override_vlm_workers,
            max_videos_per_run: input.max_videos_per_run,
            max_tokens_per_run: input.max_tokens_per_run,
            max_cost_rmb_per_run: input.max_cost_rmb_per_run,
            consecutive_fail_limit: input.consecutive_fail_limit,
            created_at: previous.map(|r| r.created_at).unwrap_or(at.clone()),
            updated_at: at,
        };
        self.store.save_schedule_rule(&rule)?;
        drop(lock);
        self.changed()?;
        Ok(rule)
    }
    pub fn toggle_rule(&self, rule_id: &str, enabled: bool) -> Result<ScheduleRule> {
        let lock = self.transitions.lock().unwrap();
        let mut rule = self
            .store
            .get_schedule_rule(rule_id)?
            .context("定时规则不存在")?;
        if !enabled {
            self.stop_rule_runs(rule_id, "规则已停用，当前调用完成后暂停")?;
        }
        rule.enabled = enabled;
        rule.updated_at = chrono::Utc::now().to_rfc3339();
        self.store.save_schedule_rule(&rule)?;
        drop(lock);
        self.changed()?;
        Ok(rule)
    }
    pub fn delete_rule(&self, rule_id: &str) -> Result<()> {
        let lock = self.transitions.lock().unwrap();
        self.stop_rule_runs(rule_id, "规则已删除，当前调用完成后暂停")?;
        self.store.delete_schedule_rule(rule_id)?;
        drop(lock);
        self.changed()
    }
    fn stop_rule_runs(&self, rule_id: &str, reason: &str) -> Result<()> {
        for (run, _) in self
            .store
            .active_schedule_runs()?
            .into_iter()
            .filter(|(r, _)| r.rule_id == rule_id)
        {
            self.queue
                .stop_schedule_run(&run.id, "stopped_manual", reason, false)?;
        }
        Ok(())
    }
    pub fn trigger_now(&self, rule_id: &str) -> Result<ScheduleRun> {
        let lock = self.transitions.lock().unwrap();
        self.queue.reconcile_schedules_at(Local::now())?;
        let rule = self
            .store
            .get_schedule_rule(rule_id)?
            .context("定时规则不存在")?;
        let run = self
            .queue
            .enqueue_schedule(&rule, None, None, true)?
            .ok_or_else(|| anyhow!("没有符合范围且未占用活跃队列的待处理视频"))?;
        drop(lock);
        self.changed()?;
        Ok(run)
    }
    pub fn stop_run(&self, run_id: &str) -> Result<ScheduleRun> {
        let lock = self.transitions.lock().unwrap();
        let run = self.queue.stop_schedule_run(
            run_id,
            "stopped_manual",
            "用户已立即停止本次定时任务",
            true,
        )?;
        drop(lock);
        self.changed()?;
        Ok(run)
    }
    pub(crate) fn tick_at(&self, now: DateTime<Local>) -> Result<()> {
        let lock = self.transitions.lock().unwrap();
        self.queue.reconcile_schedules_at(now)?;
        let mut first_error = None;
        if self.store.active_schedule_runs()?.is_empty() {
            for rule in self
                .store
                .list_schedule_rules()?
                .into_iter()
                .filter(|r| r.enabled)
            {
                let Some(window) = window_at(&rule, now) else {
                    continue;
                };
                if self.store.schedule_window_used(&rule.id, &window.key)? {
                    continue;
                }
                match self.queue.enqueue_schedule(
                    &rule,
                    Some(&window.key),
                    Some(&window.ends_at.to_rfc3339()),
                    false,
                ) {
                    Ok(Some(_)) => break,
                    Ok(None) => {}
                    Err(error) => {
                        // A moved/deleted folder or invalid rule must not starve other windows.
                        if first_error.is_none() {
                            first_error =
                                Some(error.context(format!("定时规则《{}》无法启动", rule.name)));
                        }
                    }
                }
            }
        }
        drop(lock);
        self.changed_without_wake()?;
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }
    fn changed_without_wake(&self) -> Result<()> {
        if let Some(app) = &self.app {
            app.emit("scheduler-updated", self.get_status()?)
                .context("发送定时状态事件失败")?;
        }
        Ok(())
    }
}
pub(crate) fn log_status(level: &str, message: &str, run: Option<&ScheduleRun>) {
    runtime::log(runtime::RuntimeLogEntry {
        module: "scheduler".into(),
        stage: "scheduler".into(),
        level: level.into(),
        message: message.into(),
        context: serde_json::json!({"runId":run.map(|r| &r.id),"ruleId":run.map(|r| &r.rule_id),"status":run.map(|r| &r.status)}),
        ..Default::default()
    });
}

#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod tests;
