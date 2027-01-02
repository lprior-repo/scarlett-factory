use std::future::Future;

use tokio::sync::watch;
use tokio::task::JoinHandle;

pub(super) struct ShutdownDispatcherOnDrop(pub(super) watch::Sender<bool>);

impl Drop for ShutdownDispatcherOnDrop {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

fn join_result(result: Result<u64, tokio::task::JoinError>) -> u64 {
    match result {
        Ok(settled) => settled,
        Err(error) => {
            tracing::error!(%error, "Factory dispatcher supervisor failed");
            0
        }
    }
}

async fn join_worker(worker: JoinHandle<u64>) -> u64 {
    join_result(worker.await)
}

pub(super) async fn supervise_dispatcher<F, Fut>(
    mut parent_shutdown: watch::Receiver<bool>,
    worker: F,
) -> u64
where
    F: FnOnce(watch::Receiver<bool>) -> Fut + Send + 'static,
    Fut: Future<Output = u64> + Send + 'static,
{
    let (dispatcher_shutdown, dispatcher_shutdown_rx) = watch::channel(*parent_shutdown.borrow());
    let _shutdown_on_drop = ShutdownDispatcherOnDrop(dispatcher_shutdown.clone());
    let mut worker = scarlett_runtime::background::spawn(worker(dispatcher_shutdown_rx));
    loop {
        tokio::select! {
            result = &mut worker => return join_result(result),
            changed = parent_shutdown.changed() => {
                if changed.is_err() || *parent_shutdown.borrow() {
                    dispatcher_shutdown.send_replace(true);
                    return join_worker(worker).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use scarlett_core::contracts::factory_dispatch_cycle::Slot;
    use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
    use tokio::sync::{Notify, watch};
    use tokio::time::timeout;

    use scarlett_runtime::dispatcher::slots::SlotsLedger;

    use super::supervise_dispatcher;

    #[tokio::test]
    async fn dropping_parent_supervisor_notifies_detached_worker_and_releases_slot() {
        let ledger = SlotsLedger::new();
        ledger.add_claims(SlotsInUse {
            run: 1,
            interactive: 0,
            bookkeeping: 0,
        });
        let worker_ledger = ledger.clone();
        let started = Arc::new(Notify::new());
        let worker_started = Arc::clone(&started);
        let finished = Arc::new(Notify::new());
        let worker_finished = Arc::clone(&finished);
        let cleaned = Arc::new(AtomicBool::new(false));
        let worker_cleaned = Arc::clone(&cleaned);
        let (_parent_shutdown, parent_shutdown) = watch::channel(false);
        let parent = tokio::spawn(supervise_dispatcher(
            parent_shutdown,
            move |mut shutdown| async move {
                struct ReleaseSlot(SlotsLedger);
                impl Drop for ReleaseSlot {
                    fn drop(&mut self) {
                        self.0.release(Slot::Run);
                    }
                }
                let _slot = ReleaseSlot(worker_ledger);
                worker_started.notify_one();
                let _ = shutdown.changed().await;
                worker_cleaned.store(true, Ordering::SeqCst);
                worker_finished.notify_one();
                1
            },
        ));

        assert!(
            timeout(Duration::from_secs(1), started.notified())
                .await
                .is_ok()
        );
        parent.abort();
        assert!(parent.await.is_err());
        assert!(
            timeout(Duration::from_secs(1), finished.notified())
                .await
                .is_ok()
        );
        assert!(cleaned.load(Ordering::SeqCst));
        assert_eq!(ledger.snapshot(), SlotsInUse::default());
    }

    #[tokio::test]
    async fn explicit_shutdown_joins_cleaned_worker() {
        let (shutdown, receiver) = watch::channel(false);
        let started = Arc::new(Notify::new());
        let worker_started = Arc::clone(&started);
        let parent = tokio::spawn(supervise_dispatcher(
            receiver,
            move |mut worker_shutdown| async move {
                worker_started.notify_one();
                let _ = worker_shutdown.changed().await;
                17
            },
        ));
        let started_in_time = timeout(Duration::from_secs(1), started.notified())
            .await
            .is_ok();
        shutdown.send_replace(true);
        assert!(started_in_time);
        assert_eq!(
            timeout(Duration::from_secs(1), parent)
                .await
                .ok()
                .and_then(Result::ok),
            Some(17)
        );
    }
}
