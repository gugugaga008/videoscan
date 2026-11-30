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

tokio::task_local! {
    static CONTEXT: RuntimeContext;
    static FORCE_RESTART: bool;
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
}

impl Drop for ChannelPermit {
    fn drop(&mut self) {
        if let Some(active) = &self.active {
            active.fetch_sub(1, Ordering::SeqCst);
        }
        // Release the permit after decrementing the counter; snapshots never overcount
        // an operation that just acquired the same slot.
        self.permit.take();
    }
}

async fn acquire(extract: bool) -> Result<ChannelPermit> {
    let Some(context) = current() else {
        return Ok(ChannelPermit {
            permit: None,
            active: None,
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
    Ok(ChannelPermit {
        permit: Some(permit),
        active: Some(active),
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
