//! Per-task execution context shared by the queue, pipeline and HTTP client.
//! Queue workers scope the pipeline future; each operation acquires only its own channel.

use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct RuntimeContext {
    pub token: CancellationToken,
    pub extract_slots: Arc<Semaphore>,
    pub vlm_slots: Arc<Semaphore>,
    pub extract_active: Arc<AtomicUsize>,
    pub vlm_active: Arc<AtomicUsize>,
}

#[derive(Debug, Clone)]
pub struct RetryNotice {
    /// Retry number after the initial attempt, starting at one.
    pub retry_attempt: u32,
    pub max_retries: u32,
    pub delay_ms: u64,
    pub http_status: Option<u16>,
    pub reason: String,
    /// When set, message() returns this text verbatim (e.g. adaptive degrade notes).
    pub custom_message: Option<String>,
}
impl RetryNotice {
    pub fn message(&self) -> String {
        if let Some(text) = &self.custom_message {
            return text.clone();
        }
        format!(
            "第 {}/{} 次重试 · {}，{} 秒后重试…",
            self.retry_attempt,
            self.max_retries,
            self.reason,
            self.delay_ms as f64 / 1000.0
        )
    }
}
pub type RetryReporter = Arc<dyn Fn(RetryNotice) + Send + Sync>;

/// Optional handoff for M8. M6 supplies context without creating logs or a diagnostic store.
#[derive(Debug, Clone)]
pub struct TaskFailureNotice {
    pub task_id: String,
    pub video_id: String,
    pub stage: String,
    pub error_category: String,
    pub raw_error: String,
}
pub type DiagnosticReporter = Arc<dyn Fn(TaskFailureNotice) -> Option<String> + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct RuntimeLogEntry {
    pub module: String,
    pub stage: String,
    pub level: String,
    pub message: String,
    pub video_id: Option<String>,
    pub task_id: Option<String>,
    pub context: serde_json::Value,
}
pub type RuntimeLogSink = Arc<dyn Fn(RuntimeLogEntry) -> Option<String> + Send + Sync>;
static LOG_SINK: std::sync::Mutex<Option<RuntimeLogSink>> = std::sync::Mutex::new(None);
pub fn set_log_sink(sink: RuntimeLogSink) {
    *LOG_SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
}
pub fn log(entry: RuntimeLogEntry) -> Option<String> {
    let sink = LOG_SINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    sink.and_then(|sink| sink(entry))
}

/// A separate soft-stop signal, never the token used to abort an HTTP request.
#[derive(Debug)]
pub struct GracefulPause;
impl std::fmt::Display for GracefulPause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("定时任务已温和暂停，付费结果与断点已保存")
    }
}
impl std::error::Error for GracefulPause {}
pub fn is_graceful_pause(error: &anyhow::Error) -> bool {
    error.downcast_ref::<GracefulPause>().is_some()
}
pub type UsageReporter = Arc<dyn Fn(u64, f64) -> Result<()> + Send + Sync>;
pub type PhaseCheckpoint = Arc<dyn Fn() -> Result<()> + Send + Sync>;
#[derive(Clone)]
pub struct TaskPolicy {
    pub routing_override: Option<crate::models::ModelRoutingConfig>,
    pub graceful_stop: CancellationToken,
    pub usage_reporter: UsageReporter,
    pub checkpoint: PhaseCheckpoint,
}
pub async fn policy_scope<T>(policy: TaskPolicy, future: impl Future<Output = T>) -> T {
    TASK_POLICY.scope(policy, future).await
}
pub fn routing_override() -> Option<crate::models::ModelRoutingConfig> {
    TASK_POLICY
        .try_with(|policy| policy.routing_override.clone())
        .ok()
        .flatten()
}
pub fn report_usage(tokens: u64, cost: f64) -> Result<()> {
    TASK_POLICY
        .try_with(|policy| (policy.usage_reporter)(tokens, cost))
        .unwrap_or(Ok(()))
}
/// Call only before a phase/new request or AFTER committing the preceding paid result.
pub fn check_phase() -> Result<()> {
    check_cancelled()?;
    if let Ok(result) = TASK_POLICY.try_with(|policy| -> Result<()> {
        (policy.checkpoint)()?;
        if policy.graceful_stop.is_cancelled() {
            return Err(GracefulPause.into());
        }
        Ok(())
    }) {
        result?;
    }
    Ok(())
}
pub fn graceful_token() -> CancellationToken {
    TASK_POLICY
        .try_with(|policy| policy.graceful_stop.clone())
        .unwrap_or_default()
}

tokio::task_local! {
    static TASK_POLICY: TaskPolicy;
    static CONTEXT: RuntimeContext;
    static FORCE_RESTART: bool;
    static RETRY_REPORTER: RetryReporter;
    static ACTIVITY_REPORTER: Arc<dyn Fn()+Send+Sync>;
}

pub async fn activity_scope<T>(
    reporter: Arc<dyn Fn() + Send + Sync>,
    future: impl Future<Output = T>,
) -> T {
    ACTIVITY_REPORTER.scope(reporter, future).await
}

/// Existing pipeline call sites inherit the reporter; no request-options changes are needed.
pub async fn retry_scope<T>(reporter: RetryReporter, future: impl Future<Output = T>) -> T {
    RETRY_REPORTER.scope(reporter, future).await
}
pub fn report_retry(notice: RetryNotice) {
    let _ = RETRY_REPORTER.try_with(|reporter| reporter(notice));
}

/// Scope each queue task independently. spawn_blocking must explicitly receive token().
pub async fn scope<T>(context: RuntimeContext, future: impl Future<Output = T>) -> T {
    CONTEXT.scope(context, future).await
}

pub async fn restart_scope<T>(restart: bool, future: impl Future<Output = T>) -> T {
    FORCE_RESTART.scope(restart, future).await
}
pub fn is_forced_restart() -> bool {
    FORCE_RESTART.try_with(|restart| *restart).unwrap_or(false)
}

pub fn current() -> Option<RuntimeContext> {
    CONTEXT.try_with(Clone::clone).ok()
}

pub fn token() -> CancellationToken {
    current().map(|context| context.token).unwrap_or_default()
}

pub fn check_cancelled() -> Result<()> {
    if token().is_cancelled() {
        return Err(anyhow!("任务已取消"));
    }
    Ok(())
}

pub struct ChannelPermit {
    permit: Option<OwnedSemaphorePermit>,
    active: Option<Arc<AtomicUsize>>,
    reporter: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Drop for ChannelPermit {
    fn drop(&mut self) {
        if let Some(active) = &self.active {
            active.fetch_sub(1, Ordering::SeqCst);
        }
        // Release the permit after decrementing the counter; snapshots never overcount
        // an operation that just acquired the same slot.
        self.permit.take();
        if let Some(reporter) = &self.reporter {
            reporter();
        }
    }
}

async fn acquire(extract: bool) -> Result<ChannelPermit> {
    check_phase()?;
    let graceful = graceful_token();
    let Some(context) = current() else {
        return Ok(ChannelPermit {
            permit: None,
            active: None,
            reporter: None,
        });
    };
    let (slots, active) = if extract {
        (context.extract_slots, context.extract_active)
    } else {
        (context.vlm_slots, context.vlm_active)
    };
    let permit = tokio::select! {
        biased;
        _ = context.token.cancelled() => return Err(anyhow!("任务已取消")),
        _ = graceful.cancelled() => return Err(GracefulPause.into()),
        permit = slots.acquire_owned() => permit.map_err(|_| anyhow!("并发通道已关闭"))?,
    };
    check_phase()?;
    active.fetch_add(1, Ordering::SeqCst);
    let reporter = ACTIVITY_REPORTER.try_with(Clone::clone).ok();
    if let Some(reporter) = &reporter {
        reporter();
    }
    Ok(ChannelPermit {
        permit: Some(permit),
        active: Some(active),
        reporter,
    })
}

pub async fn acquire_extract() -> Result<ChannelPermit> {
    acquire(true).await
}

pub async fn acquire_vlm() -> Result<ChannelPermit> {
    acquire(false).await
}

/// Global per-provider request pacer: enforces a minimum cooldown plus random
/// jitter between two requests to the same provider, spreads concurrent bursts
/// (anti-429), and lets a 429 worker push the provider's next slot later so
/// siblings stop hitting the same wall.
pub struct ProviderPacer {
    slots: Mutex<HashMap<String, Instant>>,
}
impl ProviderPacer {
    /// Reserve this worker's slot atomically, then wait OUTSIDE the lock. The wait
    /// is cancellable through both the task token and the graceful-stop signal.
    pub async fn wait_turn(
        &self,
        provider_key: &str,
        cooldown_ms: u64,
        jitter_ms: u64,
        token: &CancellationToken,
        graceful: &CancellationToken,
    ) -> Result<()> {
        if provider_key.is_empty() || (cooldown_ms == 0 && jitter_ms == 0) {
            return Ok(());
        }
        let gap = cooldown_ms + jitter_from_nanos(jitter_ms);
        let wait_until = {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let slot = slots.get(provider_key).copied().unwrap_or(now).max(now);
            slots.insert(provider_key.to_owned(), slot + Duration::from_millis(gap));
            slot
        };
        if wait_until <= Instant::now() {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = token.cancelled() => Err(anyhow!("任务已取消")),
            _ = graceful.cancelled() => Err(GracefulPause.into()),
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wait_until)) => Ok(()),
        }
    }
    /// A 429 pushes every other worker's next request for this provider back,
    /// clamped to 2–15 s so one flaky endpoint cannot stall the whole queue.
    pub fn penalize(&self, provider_key: &str, penalty_ms: u64) {
        if provider_key.is_empty() {
            return;
        }
        let penalty = Duration::from_millis(penalty_ms.clamp(2_000, 15_000));
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        let next = Instant::now() + penalty;
        slots
            .entry(provider_key.to_owned())
            .and_modify(|slot| *slot = (*slot).max(Instant::now()) + penalty)
            .or_insert(next);
    }
}

fn jitter_from_nanos(jitter_ms: u64) -> u64 {
    if jitter_ms == 0 {
        return 0;
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64)
        .unwrap_or(0);
    nanos % (jitter_ms + 1)
}

static PROVIDER_PACER: OnceLock<ProviderPacer> = OnceLock::new();
pub fn provider_pacer() -> &'static ProviderPacer {
    PROVIDER_PACER.get_or_init(|| ProviderPacer {
        slots: Mutex::new(HashMap::new()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn pacer_spreads_concurrent_requests_and_cancels_promptly() {
        let token = CancellationToken::new();
        let graceful = CancellationToken::new();
        // Three same-provider requests: adjacent starts must be >= cooldown apart.
        let mut times = Vec::new();
        let mut handles = Vec::new();
        for _ in 0..3 {
            let request_token = token.clone();
            let request_graceful = graceful.clone();
            handles.push(tokio::spawn(async move {
                provider_pacer()
                    .wait_turn("pace-burst", 80, 0, &request_token, &request_graceful)
                    .await
                    .unwrap();
                Instant::now()
            }));
        }
        for handle in handles {
            times.push(handle.await.unwrap());
        }
        times.sort();
        assert!(
            times[1].duration_since(times[0]) >= Duration::from_millis(70),
            "相邻请求间隔应 >= 80ms（含调度容差）"
        );
        assert!(
            times[2].duration_since(times[1]) >= Duration::from_millis(70),
            "相邻请求间隔应 >= 80ms（含调度容差）"
        );
        // A cancellation during a long cooldown must return within 50 ms.
        let occupy = CancellationToken::new();
        provider_pacer()
            .wait_turn("pace-cancel", 60_000, 0, &occupy, &CancellationToken::new())
            .await
            .unwrap(); // occupy the slot
        let cancel_token = CancellationToken::new();
        let waiting_token = cancel_token.clone();
        let waiting = tokio::spawn(async move {
            provider_pacer().wait_turn(
                "pace-cancel",
                60_000,
                0,
                &waiting_token,
                &CancellationToken::new(),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let started = Instant::now();
        cancel_token.cancel();
        let result = tokio::time::timeout(Duration::from_millis(50), waiting).await;
        let elapsed = started.elapsed();
        assert!(result.is_ok(), "冷却等待必须立即响应取消");
        assert!(result.unwrap().unwrap().is_err());
        assert!(elapsed < Duration::from_millis(50));
    }


    #[tokio::test]
    async fn graceful_stop_interrupts_semaphore_wait_without_cancelling_http_token_or_leaking_slots(
    ) {
        let context = RuntimeContext {
            token: CancellationToken::new(),
            extract_slots: Arc::new(Semaphore::new(1)),
            vlm_slots: Arc::new(Semaphore::new(0)),
            extract_active: Arc::new(AtomicUsize::new(0)),
            vlm_active: Arc::new(AtomicUsize::new(0)),
        };
        let observed = context.clone();
        let soft = CancellationToken::new();
        let policy = TaskPolicy {
            routing_override: None,
            graceful_stop: soft.clone(),
            usage_reporter: Arc::new(|_, _| Ok(())),
            checkpoint: Arc::new(|| Ok(())),
        };
        policy_scope(
            policy,
            scope(context, async {
                let extract = acquire_extract().await.unwrap();
                let stop = async {
                    tokio::task::yield_now().await;
                    soft.cancel();
                };
                let (result, _) = tokio::join!(acquire_vlm(), stop);
                assert!(is_graceful_pause(&result.err().unwrap()));
                assert!(!observed.token.is_cancelled());
                assert!(is_graceful_pause(&check_phase().unwrap_err()));
                drop(extract);
            }),
        )
        .await;
        assert_eq!(observed.extract_active.load(Ordering::SeqCst), 0);
        assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 0);
        assert_eq!(observed.extract_slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn explicit_restart_is_scoped_and_retry_defaults_to_resume() {
        assert!(!is_forced_restart());
        restart_scope(true, async {
            assert!(is_forced_restart());
            restart_scope(false, async {
                assert!(!is_forced_restart());
            })
            .await;
            assert!(is_forced_restart());
        })
        .await;
        assert!(!is_forced_restart());
    }

    #[tokio::test]
    async fn channels_are_independent_and_waiting_is_cancellable() {
        let context = RuntimeContext {
            token: CancellationToken::new(),
            extract_slots: Arc::new(Semaphore::new(1)),
            vlm_slots: Arc::new(Semaphore::new(1)),
            extract_active: Arc::new(AtomicUsize::new(0)),
            vlm_active: Arc::new(AtomicUsize::new(0)),
        };
        let observed = context.clone();
        scope(context, async {
            let extract = acquire_extract().await.unwrap();
            let http = acquire_vlm().await.unwrap();
            assert_eq!(observed.extract_active.load(Ordering::SeqCst), 1);
            assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 1);
            let waiting = acquire_extract();
            let cancel = async {
                tokio::task::yield_now().await;
                observed.token.cancel();
            };
            let (result, _) = tokio::join!(waiting, cancel);
            assert!(result.is_err());
            drop(extract);
            drop(http);
        })
        .await;
        assert_eq!(observed.extract_active.load(Ordering::SeqCst), 0);
        assert_eq!(observed.vlm_active.load(Ordering::SeqCst), 0);
        assert_eq!(observed.extract_slots.available_permits(), 1);
        assert_eq!(observed.vlm_slots.available_permits(), 1);
    }
}
