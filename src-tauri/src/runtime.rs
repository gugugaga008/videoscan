//! Per-task execution context shared by the queue, pipeline and HTTP client.
//! Queue workers scope the pipeline future; each operation acquires only its own channel.

use anyhow::{anyhow, Result};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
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
}
impl RetryNotice {
    pub fn message(&self) -> String {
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

tokio::task_local! {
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
        permit = slots.acquire_owned() => permit.map_err(|_| anyhow!("并发通道已关闭"))?,
    };
    if context.token.is_cancelled() {
        return Err(anyhow!("任务已取消"));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
