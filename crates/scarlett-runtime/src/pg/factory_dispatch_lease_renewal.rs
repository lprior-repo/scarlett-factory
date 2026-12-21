use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

#[derive(Debug)]
pub enum LeaseFailure<R> {
    Lost,
    Renewal(R),
}

#[derive(Debug)]
pub enum LeaseError<R, X> {
    Effect(X),
    Lease(LeaseFailure<R>),
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub async fn with_lease<T, X, R, Renew, RenewFut, Effect>(
    lease_ms: i64,
    renew: Renew,
    effect: Effect,
) -> Result<T, LeaseError<R, X>>
where
    Renew: Fn(i64) -> RenewFut,
    RenewFut: Future<Output = Result<bool, R>>,
    Effect: Future<Output = Result<T, X>>,
{
    // A zero period would turn the renewal loop into a busy spin against the database.
    let period_ms = lease_ms.div_euclid(3).max(1);
    let period = Duration::from_millis(u64::try_from(period_ms).unwrap_or(1));
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let renewals = renew_until_stopped(lease_ms, period, &renew, stop_rx);
    let run = async {
        let result = effect.await;
        let _ = stop_tx.send(());
        result
    };
    let (result, failure) = tokio::join!(run, renewals);
    match (result, failure) {
        (Err(error), _) => Err(LeaseError::Effect(error)),
        (Ok(_), Some(failure)) => Err(LeaseError::Lease(failure)),
        (Ok(value), None) => Ok(value),
    }
}

async fn renew_until_stopped<R, Renew, RenewFut>(
    lease_ms: i64,
    period: Duration,
    renew: &Renew,
    mut stop: oneshot::Receiver<()>,
) -> Option<LeaseFailure<R>>
where
    Renew: Fn(i64) -> RenewFut,
    RenewFut: Future<Output = Result<bool, R>>,
{
    let mut ticks = interval_at(Instant::now() + period, period);
    // Rebase after a slow renewal instead of immediately running an overdue tick.
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut failure = None;
    loop {
        let ticked = tokio::select! {
            _ = ticks.tick() => true,
            _ = &mut stop => false,
        };
        if !ticked {
            return failure;
        }
        match renew(now_ms() + lease_ms).await {
            // A successful renewal proves the lease is alive: clear any transient
            // failure recorded by an earlier tick so it cannot postpone a healthy run.
            Ok(true) => failure = None,
            // A definitive loss cannot be undone by renewing: any later claim fences
            // this token, so further renewals would only hammer the database.
            Ok(false) => return Some(LeaseFailure::Lost),
            Err(error) => failure = Some(LeaseFailure::Renewal(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::with_lease;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn recovered_transient_renewal_failure_does_not_taint_a_healthy_run() {
        let calls = Arc::new(AtomicUsize::new(0));
        let renew_calls = Arc::clone(&calls);
        let renew = move |_expires_at: i64| {
            let calls = Arc::clone(&renew_calls);
            async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err::<bool, String>("transient db blip".to_owned())
                } else {
                    Ok(true)
                }
            }
        };
        let effect = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            Ok::<u8, String>(7)
        };
        let outcome = with_lease(60, renew, effect).await;
        assert!(
            matches!(outcome, Ok(7)),
            "a renewal failure recovered by a later successful renewal must not taint the run, got {outcome:?}"
        );
        assert!(
            calls.load(Ordering::SeqCst) >= 2,
            "the test must exercise at least one failed followed by one successful renewal, got {}",
            calls.load(Ordering::SeqCst)
        );
    }
}
