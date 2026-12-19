use tokio::task::JoinSet;

use super::{SETTLE_WARNING, ServeReport};

pub(super) fn finish_cycle(
    in_flight: &mut JoinSet<bool>,
    report: &mut ServeReport,
    dispatcher: &mut crate::dispatcher::dispatcher::Dispatcher,
) -> bool {
    while let Some(joined) = in_flight.try_join_next() {
        match joined {
            Ok(true) => report.settled += 1,
            Ok(false) => {}
            Err(error) => {
                eprintln!("{SETTLE_WARNING}: {error}");
                report.unresolved += 1;
            }
        }
    }
    dispatcher.finish_cycle()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::task::JoinSet;

    use super::finish_cycle;
    use crate::dispatcher::dispatcher::Dispatcher;
    use crate::dispatcher::serve::ServeReport;
    use scarlett_core::contracts::factory_dispatch_wake::WakeAction;

    #[tokio::test]
    async fn completed_tasks_are_reaped_before_a_wake_driven_next_cycle()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut in_flight = JoinSet::new();
        let completed = Arc::new(AtomicBool::new(false));
        let completed_by_task = completed.clone();
        in_flight.spawn(async move {
            completed_by_task.store(true, Ordering::Release);
            true
        });

        tokio::time::timeout(Duration::from_secs(1), async {
            while !completed.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        let pool = sqlx::PgPool::connect_lazy("postgres://localhost/dispatcher_unit")?;
        let mut dispatcher = Dispatcher::new("owner-a", pool);
        dispatcher.start();
        assert_eq!(dispatcher.wake(), WakeAction::StartCycle);

        let mut report = ServeReport::default();
        assert!(finish_cycle(&mut in_flight, &mut report, &mut dispatcher,));

        assert!(in_flight.is_empty());
        assert_eq!(report.settled, 1);
        Ok(())
    }

    #[tokio::test]
    async fn panicking_settlement_is_unresolved_without_losing_sibling_settled()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut in_flight = JoinSet::new();
        let panicking = Arc::new(AtomicBool::new(false));
        let settled = Arc::new(AtomicBool::new(false));

        // Panic first so the reap loop must continue past the JoinError and
        // still count the sibling that settles.
        let panicking_for_sibling = panicking.clone();
        in_flight.spawn(async move {
            panicking_for_sibling.store(true, Ordering::Release);
            panic!("settlement panic");
        });
        let panicking_for_sibling = panicking.clone();
        let settled_for_task = settled.clone();
        in_flight.spawn(async move {
            while !panicking_for_sibling.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
            settled_for_task.store(true, Ordering::Release);
            true
        });

        tokio::time::timeout(Duration::from_secs(1), async {
            while !settled.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        let pool = sqlx::PgPool::connect_lazy("postgres://localhost/dispatcher_unit")?;
        let mut dispatcher = Dispatcher::new("owner-a", pool);
        dispatcher.start();
        assert_eq!(dispatcher.wake(), WakeAction::StartCycle);

        let mut report = ServeReport::default();
        assert!(finish_cycle(&mut in_flight, &mut report, &mut dispatcher));

        assert!(in_flight.is_empty());
        assert_eq!(report.settled, 1);
        assert_eq!(report.unresolved, 1);
        Ok(())
    }
}
