use std::sync::LazyLock;
use std::time::Duration;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(crate) static QUEUE: LazyLock<QueueWorkers> = LazyLock::new(QueueWorkers::default);

#[derive(Default)]
pub(crate) struct QueueWorkers {
    tasks: TaskTracker,
    admission: std::sync::Mutex<()>,
    panicked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    cancel: CancellationToken,
    stopping: CancellationToken,
}

impl QueueWorkers {
    pub(crate) fn stopping(&self) -> CancellationToken {
        self.stopping.clone()
    }

    pub(crate) fn track<T: Send + 'static>(
        &self,
        lane: &'static str,
        work: impl Future<Output = T> + Send + 'static,
    ) -> tokio::task::JoinHandle<Option<T>> {
        self.run(lane, async move { Some(work.await) })
    }

    pub(crate) fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = Option<T>> + Send + 'static,
    ) -> tokio::task::JoinHandle<Option<T>> {
        self.run("agent queue", work)
    }

    fn run<T: Send + 'static>(
        &self,
        lane: &'static str,
        work: impl Future<Output = Option<T>> + Send + 'static,
    ) -> tokio::task::JoinHandle<Option<T>> {
        use futures_util::FutureExt;
        let _admission = self.admission.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.tasks.is_closed() {
            return self.tasks.spawn(std::future::ready(None));
        }
        let panicked = self.panicked.clone();
        let cancel = self.cancel.clone();
        self.tasks.spawn(async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                result = std::panic::AssertUnwindSafe(work).catch_unwind() => match result {
                    Ok(output) => output,
                    Err(_) => {
                        panicked.store(true, std::sync::atomic::Ordering::Release);
                        tracing::error!(lane, "Tracked server task panicked");
                        None
                    }
                },
            }
        })
    }

    pub(crate) fn close(&self) {
        {
            let _admission = self.admission.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            self.tasks.close();
        }
        self.stopping.cancel();
    }

    pub(crate) async fn drain(&self, budget: Duration) -> std::io::Result<()> {
        self.close();
        let deadline = tokio::time::Instant::now() + budget;
        let grace = deadline - (budget / 10).min(Duration::from_secs(1));
        let drained = tokio::time::timeout_at(grace, self.tasks.wait()).await.is_ok();
        self.cancel.cancel();
        if drained {
            if self.panicked.load(std::sync::atomic::Ordering::Acquire) {
                return Err(std::io::Error::other("server queue task panicked"));
            }
            return Ok(());
        }
        tokio::time::timeout_at(deadline, self.tasks.wait())
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "server task cancellation stalled"))?;
        Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "server task drain timed out"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn dropped_receipt_still_finishes_before_queue_shutdown() {
        let workers = QueueWorkers::default();
        let (release, pending) = oneshot::channel();
        let (finished, done) = oneshot::channel();
        drop(workers.spawn(async move {
            pending.await.unwrap();
            finished.send(17).unwrap();
            Some(())
        }));
        let drain = workers.drain(Duration::from_secs(1));
        tokio::pin!(drain);
        tokio::select! {
            biased;
            result = &mut drain => panic!("early drain: {result:?}"),
            () = std::future::ready(()) => {}
        }
        release.send(()).unwrap();
        drain.await.unwrap();
        assert_eq!(done.await.unwrap(), 17);
    }

    #[tokio::test]
    async fn queue_rejects_dispatch_during_grace_and_reports_worker_panics() {
        let workers = QueueWorkers::default();
        let failed = workers.track("panic", async { panic!("queue failure") });
        workers.close();
        let (effect, observed) = oneshot::channel();
        let late = workers.track("late", async move { effect.send(1) });
        assert!(late.await.unwrap().is_none());
        assert!(observed.await.is_err());
        assert!(failed.await.unwrap().is_none());
        let error = workers.drain(Duration::from_secs(1)).await.unwrap_err();
        assert!(error.to_string().contains("panicked"));
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_releases_active_work_and_prevents_late_dispatch() {
        let workers = QueueWorkers::default();
        let (release, pending) = oneshot::channel::<()>();
        drop(workers.spawn(async move { pending.await.ok() }));
        let error = workers.drain(Duration::from_millis(100)).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(release.is_closed());
        assert_eq!(workers.spawn(async { Some(9) }).await.unwrap(), None);
    }
}
