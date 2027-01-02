use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::task::{AbortHandle, Id, JoinHandle};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

static TASKS: LazyLock<BackgroundTasks> = LazyLock::new(BackgroundTasks::default);

#[derive(Default)]
struct Registry {
    active: HashMap<Id, AbortHandle>,
    panicked: bool,
}

#[derive(Default)]
struct BackgroundTasks {
    registry: Arc<Mutex<Registry>>,
    tracker: TaskTracker,
    stopping: CancellationToken,
}

struct Registration {
    registry: Arc<Mutex<Registry>>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut registry = self.registry.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = tokio::task::try_id() {
            registry.active.remove(&id);
        }
    }
}

impl BackgroundTasks {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[track_caller]
    fn submit<F>(&self, runtime: &tokio::runtime::Handle, work: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let mut registry = self.registry();
        if self.tracker.is_closed() {
            return None;
        }
        use futures_util::FutureExt as _;
        let guard = Registration {
            registry: Arc::clone(&self.registry),
        };
        let location = std::panic::Location::caller();
        let task = self.tracker.spawn_on(async move {
            let registration = guard;
            match std::panic::AssertUnwindSafe(work).catch_unwind().await {
                Ok(output) => output,
                Err(payload) => {
                    registration.registry.lock().unwrap_or_else(PoisonError::into_inner).panicked = true;
                    tracing::error!(%location, "Background task panicked");
                    std::panic::resume_unwind(payload)
                }
            }
        }, runtime);
        registry.active.insert(task.id(), task.abort_handle());
        Some(task)
    }

    fn close(&self) {
        {
            let _admission = self.registry();
            self.tracker.close();
        }
        self.stopping.cancel();
    }

    async fn drain(&self, budget: Duration) -> std::io::Result<()> {
        self.close();
        let deadline = tokio::time::Instant::now() + budget;
        let grace = deadline - (budget / 10).min(Duration::from_secs(1));
        if tokio::time::timeout_at(grace, self.tracker.wait()).await.is_err() {
            for task in self.registry().active.values() {
                task.abort();
            }
            if tokio::time::timeout_at(deadline, self.tracker.wait()).await.is_err() {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "background cancellation stalled"));
            }
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "background work cancelled"));
        }
        if self.registry().panicked {
            return Err(std::io::Error::other("background task panicked"));
        }
        Ok(())
    }
}

#[track_caller]
pub fn try_spawn<F>(work: F) -> Option<JoinHandle<F::Output>>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    TASKS.submit(&tokio::runtime::Handle::current(), work)
}

#[track_caller]
pub fn spawn<F>(work: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match try_spawn(work) {
        Some(task) => task,
        None => {
            tracing::warn!(location = %std::panic::Location::caller(), "Background task rejected during shutdown");
            let receipt = TASKS.tracker.spawn(std::future::pending());
            receipt.abort();
            receipt
        }
    }
}

pub fn close() {
    TASKS.close();
}

pub async fn drain(budget: Duration) -> std::io::Result<()> {
    TASKS.drain(budget).await
}

#[track_caller]
pub(crate) fn dispatch_on<F>(runtime: &tokio::runtime::Handle, work: F)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if TASKS.submit(runtime, work).is_none() {
        tracing::warn!(location = %std::panic::Location::caller(), "Settlement rejected during shutdown");
    }
}

pub(crate) async fn stopping() {
    TASKS.stopping.cancelled().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{runtime::Handle, sync::oneshot};

    #[tokio::test(start_paused = true)]
    async fn drain_waits_for_work_without_a_receipt_and_rejects_late_dispatch() {
        let tasks = BackgroundTasks::default();
        let (release, wait) = oneshot::channel::<u32>();
        let (finished, mut result) = oneshot::channel();
        drop(tasks.submit(&Handle::current(), async move {
            finished.send(wait.await.unwrap()).unwrap();
        }).unwrap());
        let drain = tasks.drain(Duration::from_secs(5));
        tokio::pin!(drain);
        tokio::select! {
            biased;
            result = &mut drain => panic!("early drain: {result:?}"),
            () = std::future::ready(()) => {}
        }
        let (late, mut effect) = oneshot::channel();
        assert!(tasks.submit(&Handle::current(), async move { late.send(9) }).is_none());
        assert_eq!(effect.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        release.send(17).unwrap();
        drain.await.unwrap();
        assert_eq!(result.try_recv(), Ok(17));
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_cancels_and_reaps_blocked_work_within_budget() {
        let tasks = BackgroundTasks::default();
        let (release, wait) = oneshot::channel::<()>();
        let task = tasks.submit(&Handle::current(), wait).unwrap();
        let start = tokio::time::Instant::now();
        let budget = Duration::from_secs(5);
        let error = tasks.drain(budget).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(start.elapsed() <= budget);
        assert!(release.is_closed());
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(tasks.registry().active.is_empty());
    }

    #[tokio::test]
    async fn panic_is_reported_even_when_the_request_drops_its_receipt() {
        let tasks = BackgroundTasks::default();
        drop(tasks.submit(&Handle::current(), async { panic!("worker failed") }).unwrap());
        let error = tasks.drain(Duration::from_secs(1)).await.unwrap_err();
        assert!(error.to_string().contains("panicked"));
        assert!(tasks.registry().active.is_empty());
    }
}
