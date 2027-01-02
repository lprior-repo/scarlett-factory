use std::{fmt::Display, future::Future, time::Duration};
use tokio::sync::{Notify, watch};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const MAX_IDLE_RECHECK: Duration = Duration::from_secs(60 * 60);

pub(super) enum PumpOutcome {
    Settled,
    Idle(Option<Duration>),
}

pub(super) async fn run<F, Fut, E>(
    wake: &Notify,
    mut shutdown: watch::Receiver<bool>,
    mut attempt: F,
) -> u64
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<PumpOutcome, E>>,
    E: Display,
{
    let mut settled = 0u64;
    loop {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return settled;
        }

        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let (delay, listen_for_wake) = match classify_attempt(attempt().await, &mut settled) {
            AttemptStep::Settled => {
                tokio::task::yield_now().await;
                continue;
            }
            AttemptStep::Wait {
                delay,
                listen_for_wake,
            } => (delay, listen_for_wake),
        };

        tokio::select! {
            biased;
            _ = shutdown.wait_for(|stopped| *stopped) => return settled,
            () = &mut notified, if listen_for_wake => {}
            () = tokio::time::sleep(delay) => {}
        }
    }
}

pub(super) async fn run_owned<F, Fut, E>(
    wake: std::sync::Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
    mut attempt: F,
) -> u64
where
    F: FnMut() -> Fut + Send,
    Fut: Future<Output = Result<PumpOutcome, E>> + Send,
    E: Display + Send,
{
    let mut settled = 0u64;
    loop {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return settled;
        }

        let notified = wake.clone().notified_owned();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let (delay, listen_for_wake) = match classify_attempt(attempt().await, &mut settled) {
            AttemptStep::Settled => {
                tokio::task::yield_now().await;
                continue;
            }
            AttemptStep::Wait {
                delay,
                listen_for_wake,
            } => (delay, listen_for_wake),
        };

        tokio::select! {
            biased;
            _ = shutdown.wait_for(|stopped| *stopped) => return settled,
            () = &mut notified, if listen_for_wake => {}
            () = tokio::time::sleep(delay) => {}
        }
    }
}

enum AttemptStep {
    Settled,
    Wait {
        delay: Duration,
        listen_for_wake: bool,
    },
}

fn classify_attempt<E: Display>(result: Result<PumpOutcome, E>, settled: &mut u64) -> AttemptStep {
    match result {
        Ok(PumpOutcome::Settled) => {
            *settled = settled.saturating_add(1);
            AttemptStep::Settled
        }
        Ok(PumpOutcome::Idle(next_due)) => AttemptStep::Wait {
            delay: next_due.map_or(POLL_INTERVAL, |due| {
                due.clamp(POLL_INTERVAL, MAX_IDLE_RECHECK)
            }),
            listen_for_wake: true,
        },
        Err(error) => {
            tracing::error!("Native Factory dispatch check failed: {error}");
            AttemptStep::Wait {
                delay: POLL_INTERVAL,
                listen_for_wake: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use tokio::sync::{mpsc, oneshot};

    use super::*;

    #[tokio::test]
    async fn a_wake_during_a_stale_check_starts_another_check() {
        let wake = Notify::new();
        let (stop, receiver) = watch::channel(false);
        let (started, mut checks) = mpsc::channel(2);
        let (finish, held_check) = oneshot::channel::<()>();
        let mut held_check = Some(held_check);
        let worker = run(&wake, receiver, || {
            let started = &started;
            let held_check = held_check.take();
            async move {
                assert!(started.try_send(()).is_ok());
                if let Some(held_check) = held_check {
                    let () = held_check.await?;
                }
                Ok::<_, oneshot::error::RecvError>(PumpOutcome::Idle(Some(MAX_IDLE_RECHECK)))
            }
        });
        let client = async {
            assert_eq!(checks.recv().await, Some(()));
            wake.notify_waiters();
            assert!(finish.send(()).is_ok());
            assert_eq!(checks.recv().await, Some(()));
            stop.send_replace(true);
        };
        let completed = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(worker, client).0
        })
        .await;
        assert_eq!(completed.ok(), Some(0));
    }

    #[tokio::test]
    async fn shutdown_waits_for_the_claim_to_settle_without_starting_another() {
        let wake = Notify::new();
        let (stop, receiver) = watch::channel(false);
        let (entered, claimed) = oneshot::channel();
        let (finish, commit) = oneshot::channel::<()>();
        let mut entered = Some(entered);
        let mut commit = Some(commit);
        let worker = run(&wake, receiver, || {
            let entered = entered.take();
            let commit = commit.take();
            async move {
                assert!(entered.is_some_and(|entered| entered.send(()).is_ok()));
                if let Some(commit) = commit {
                    let () = commit.await?;
                }
                Ok::<_, oneshot::error::RecvError>(PumpOutcome::Settled)
            }
        });
        let client = async {
            assert_eq!(claimed.await.ok(), Some(()));
            stop.send_replace(true);
            wake.notify_one();
            assert!(finish.send(()).is_ok());
        };
        let completed = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(worker, client).0
        })
        .await;
        assert_eq!(completed.ok(), Some(1));
    }

    #[tokio::test]
    async fn closing_the_owner_stops_an_idle_lane() {
        let wake = Notify::new();
        let (stop, receiver) = watch::channel(false);
        let (entered, first_check) = oneshot::channel();
        let mut entered = Some(entered);
        let worker = run(&wake, receiver, || {
            assert!(
                entered
                    .take()
                    .is_some_and(|entered| entered.send(()).is_ok())
            );
            async { Ok::<_, Infallible>(PumpOutcome::Idle(None)) }
        });
        let client = async {
            assert_eq!(first_check.await.ok(), Some(()));
            drop(stop);
        };
        let completed = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(worker, client).0
        })
        .await;
        assert_eq!(completed.ok(), Some(0));
    }
}
