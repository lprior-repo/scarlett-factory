use std::{future::Future, time::Duration};
use tokio_util::task::TaskTracker;

pub(crate) struct BackgroundTasks {
    tracker: TaskTracker,
}

impl BackgroundTasks {
    pub(crate) fn new() -> Self {
        Self {
            tracker: TaskTracker::new(),
        }
    }

    pub(crate) fn spawn<F>(&self, future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tracker.spawn(future)
    }

    pub(crate) async fn drain(&self, budget: Duration) {
        self.tracker.close();
        if tokio::time::timeout(budget, self.tracker.wait())
            .await
            .is_err()
            && !self.tracker.is_empty()
        {
            eprintln!(
                "native background tasks did not drain: {} still running",
                self.tracker.len()
            );
        }
    }
}

impl Default for BackgroundTasks {
    fn default() -> Self {
        Self::new()
    }
}

static BACKGROUND_TASKS: std::sync::LazyLock<BackgroundTasks> =
    std::sync::LazyLock::new(BackgroundTasks::new);

pub(crate) fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    BACKGROUND_TASKS.spawn(future)
}

pub(crate) async fn drain(budget: Duration) {
    BACKGROUND_TASKS.drain(budget).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn drain_waits_for_tracked_work_after_its_handle_is_dropped() {
        let tasks = BackgroundTasks::new();
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handle = {
            let release = release.clone();
            let finished = finished.clone();
            tasks.spawn(async move {
                release.notified().await;
                finished.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        };
        drop(handle);
        let draining = {
            let tasks = &tasks;
            async move { tasks.drain(Duration::from_secs(5)).await }
        };
        tokio::pin!(draining);
        tokio::select! {
            _ = &mut draining => panic!("drain finished before the tracked work did"),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
        assert!(!finished.load(std::sync::atomic::Ordering::SeqCst));
        release.notify_one();
        draining.await;
        assert!(finished.load(std::sync::atomic::Ordering::SeqCst));
        assert!(tasks.tracker.is_empty());
    }

    #[tokio::test]
    async fn drain_returns_after_the_budget_when_work_is_still_running() {
        let tasks = BackgroundTasks::new();
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let handle = {
            let release = release.clone();
            tasks.spawn(async move { release.notified().await })
        };
        tasks.drain(Duration::from_millis(50)).await;
        assert_eq!(tasks.tracker.len(), 1);
        release.notify_one();
        handle.await.expect("tracked task panicked");
        assert!(tasks.tracker.is_empty());
    }
}
