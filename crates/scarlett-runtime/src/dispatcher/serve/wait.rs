use std::time::Duration;

use scarlett_core::contracts::factory_dispatch_policy::POLL_MS;
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep_until};

use super::maintenance::{JoinedMaintenance, MaintenanceTasks};

#[derive(Debug)]
pub(super) enum IdleWake {
    Deadline,
    Broker,
    Local,
    Settlement,
    Maintenance(JoinedMaintenance),
    Shutdown,
}

/// Wait until the idle deadline or the first wake signal arrives.
///
/// The wait is sliced at [`POLL_MS`] so broker wakes queued while the replica
/// sleeps (idle delay may reach `IDLE_RECHECK_MS`) cannot starve the next
/// dispatch cycle: the broker subscription is a synchronous channel that is
/// only drained here, between slices.
pub(super) async fn wait_for_idle_wake(
    idle_deadline: Instant,
    shutdown: &mut watch::Receiver<bool>,
    wake: &Notify,
    settlement_wake: &Notify,
    maintenance: &mut MaintenanceTasks,
    mut drain_broker_wakes: impl FnMut() -> usize,
) -> IdleWake {
    loop {
        let now = Instant::now();
        let next_wake_at = idle_deadline.min(now + Duration::from_millis(POLL_MS as u64));
        return tokio::select! {
            biased;
            _ = wake.notified() => IdleWake::Local,
            _ = settlement_wake.notified() => IdleWake::Settlement,
            _ = shutdown.changed() => IdleWake::Shutdown,
            _ = sleep_until(next_wake_at) => {
                if next_wake_at >= idle_deadline {
                    IdleWake::Deadline
                } else if drain_broker_wakes() > 0 {
                    IdleWake::Broker
                } else {
                    continue;
                }
            }
            joined = maintenance.tasks.join_next_with_id(), if !maintenance.is_empty() => {
                IdleWake::Maintenance(joined)
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::feed::dispatch_wake::{publish_dispatch_wake, subscribe_dispatch_wakes};
    use crate::feed::memory_broker::MemoryBroker;
    use scarlett_core::contracts::factory_dispatch_policy::IDLE_RECHECK_MS;

    struct Fixture {
        subscription: crate::feed::dispatch_wake::DispatchWakeSubscription,
        wake: std::sync::Arc<Notify>,
        settlement_wake: Notify,
        shutdown_tx: watch::Sender<bool>,
        shutdown_rx: watch::Receiver<bool>,
        maintenance: MaintenanceTasks,
    }

    fn fixture() -> Fixture {
        let broker = MemoryBroker::new();
        let subscription =
            subscribe_dispatch_wakes(&broker, "replica-a").expect("wake subscription");
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Fixture {
            subscription,
            wake: std::sync::Arc::new(Notify::new()),
            settlement_wake: Notify::new(),
            shutdown_tx,
            shutdown_rx,
            maintenance: MaintenanceTasks::new(),
        }
    }

    async fn wait(fx: &mut Fixture, idle_deadline: Instant) -> IdleWake {
        wait_for_idle_wake(
            idle_deadline,
            &mut fx.shutdown_rx,
            &fx.wake,
            &fx.settlement_wake,
            &mut fx.maintenance,
            &mut || fx.subscription.drain_wakes(),
        )
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn broker_wake_interrupts_a_one_hour_idle_wait() {
        let broker = MemoryBroker::new();
        let subscription =
            subscribe_dispatch_wakes(&broker, "replica-a").expect("wake subscription");
        let publisher = tokio::spawn({
            let broker = broker.clone();
            async move {
                // Publish mid-slice so the drain at the next 1s boundary is
                // deterministic under the paused clock.
                tokio::time::sleep(Duration::from_millis(3_500)).await;
                publish_dispatch_wake(&broker, "replica-b").expect("peer wake publishes");
            }
        });
        let mut fx = fixture();
        let start = Instant::now();
        let idle_deadline = start + Duration::from_millis(IDLE_RECHECK_MS as u64);
        let source = wait_for_idle_wake(
            idle_deadline,
            &mut fx.shutdown_rx,
            &fx.wake,
            &fx.settlement_wake,
            &mut fx.maintenance,
            &mut || subscription.drain_wakes(),
        )
        .await;
        publisher.await.expect("publisher task completes");
        assert!(matches!(source, IdleWake::Broker));
        assert_eq!(start.elapsed(), Duration::from_secs(4));
    }

    #[tokio::test(start_paused = true)]
    async fn idle_wait_reaches_its_deadline_when_no_wake_arrives() {
        let mut fx = fixture();
        let start = Instant::now();
        let idle_deadline = start + Duration::from_millis(IDLE_RECHECK_MS as u64);
        let source = wait(&mut fx, idle_deadline).await;
        assert!(matches!(source, IdleWake::Deadline));
        assert_eq!(
            start.elapsed(),
            Duration::from_millis(IDLE_RECHECK_MS as u64)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn local_wake_interrupts_a_long_idle_wait() {
        let mut fx = fixture();
        let signaler = tokio::spawn({
            let wake = fx.wake.clone();
            async move {
                // Notify mid-slice so the next 1s boundary observes it
                // deterministically under the paused clock.
                tokio::time::sleep(Duration::from_millis(2_500)).await;
                wake.notify_one();
            }
        });
        let start = Instant::now();
        let idle_deadline = start + Duration::from_millis(IDLE_RECHECK_MS as u64);
        let source = wait(&mut fx, idle_deadline).await;
        signaler.await.expect("signaler task completes");
        assert!(matches!(source, IdleWake::Local));
        assert_eq!(start.elapsed(), Duration::from_millis(2500));
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_interrupts_a_long_idle_wait() {
        let mut fx = fixture();
        let shutdown_tx = fx.shutdown_tx.clone();
        let shutdown_signal = tokio::spawn(async move {
            // Send mid-slice so the next 1s boundary observes it
            // deterministically under the paused clock.
            tokio::time::sleep(Duration::from_millis(3_500)).await;
            shutdown_tx.send(true).expect("shutdown value sent");
        });
        let start = Instant::now();
        let idle_deadline = start + Duration::from_millis(IDLE_RECHECK_MS as u64);
        let source = wait(&mut fx, idle_deadline).await;
        shutdown_signal
            .await
            .expect("shutdown signal task completes");
        assert!(matches!(source, IdleWake::Shutdown));
        assert_eq!(start.elapsed(), Duration::from_millis(3500));
    }
}
