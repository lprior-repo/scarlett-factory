use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, interval_at, sleep_until};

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
    let elapsed = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed,
        Err(_) => return 0,
    };
    match i64::try_from(elapsed.as_millis()) {
        Ok(milliseconds) => milliseconds,
        Err(_) => i64::MAX,
    }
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
    if lease_ms <= 0 {
        return Err(LeaseError::Lease(LeaseFailure::Lost));
    }
    let period_ms = lease_ms.div_euclid(3).max(1);
    let period = match u64::try_from(period_ms) {
        Ok(milliseconds) => Duration::from_millis(milliseconds),
        Err(_) => Duration::from_millis(1),
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let renewals = renew_until_stopped(lease_ms, period, &renew, stop_rx);
    tokio::pin!(effect);
    tokio::pin!(renewals);
    tokio::select! {
        biased;
        failure = &mut renewals => Err(renewal_failure(failure)),
        result = &mut effect => {
            let _ = stop_tx.send(());
            let failure = (&mut renewals).await;
            effect_outcome(result, failure)
        }
    }
}

fn renewal_failure<X, R>(failure: Option<LeaseFailure<R>>) -> LeaseError<R, X> {
    match failure {
        Some(failure) => LeaseError::Lease(failure),
        None => LeaseError::Lease(LeaseFailure::Lost),
    }
}

fn effect_outcome<T, X, R>(
    result: Result<T, X>,
    failure: Option<LeaseFailure<R>>,
) -> Result<T, LeaseError<R, X>> {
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
    let lease_window = match u64::try_from(lease_ms.max(1)) {
        Ok(milliseconds) => Duration::from_millis(milliseconds),
        Err(_) => Duration::from_millis(1),
    };
    let started = Instant::now();
    let Some((mut next_tick, mut deadline, mut ticks)) =
        renewal_schedule(started, period, lease_window)
    else {
        return Some(LeaseFailure::Lost);
    };
    // Rebase after a slow renewal instead of immediately running an overdue tick.
    let mut failure = None;
    loop {
        if Instant::now() >= deadline {
            return Some(LeaseFailure::Lost);
        }
        tokio::select! {
            _ = ticks.tick() => {}
            _ = sleep_until(deadline) => return Some(LeaseFailure::Lost),
            _ = &mut stop => return failure,
        }
        let renewal_started = Instant::now();
        let renewal = tokio::select! {
            result = renew(now_ms().saturating_add(lease_ms.max(1))) => result,
            _ = sleep_until(deadline) => return Some(LeaseFailure::Lost),
        };
        if Instant::now() >= deadline {
            return Some(LeaseFailure::Lost);
        }
        match renewal {
            // A successful renewal proves the lease is alive: clear any transient
            // failure recorded by an earlier tick so it cannot postpone a healthy run.
            Ok(true) => {
                failure = None;
                let Some(next) = renewal_started.checked_add(lease_window) else {
                    return Some(LeaseFailure::Lost);
                };
                deadline = next;
                if Instant::now() >= deadline {
                    return Some(LeaseFailure::Lost);
                }
            }
            // A definitive loss cannot be undone by renewing: any later claim fences
            // this token, so further renewals would only hammer the database.
            Ok(false) => return Some(LeaseFailure::Lost),
            Err(error) => failure = Some(LeaseFailure::Renewal(error)),
        }
        if stop.try_recv().is_ok() {
            return failure;
        }
        let Some(next) = Instant::now().checked_add(period) else {
            return Some(LeaseFailure::Lost);
        };
        next_tick = next.min(deadline);
        ticks = delayed_interval(next_tick, period);
    }
}

fn renewal_schedule(
    started: Instant,
    period: Duration,
    lease_window: Duration,
) -> Option<(Instant, Instant, tokio::time::Interval)> {
    let next_tick = started.checked_add(period)?;
    let deadline = started.checked_add(lease_window)?;
    Some((next_tick, deadline, delayed_interval(next_tick, period)))
}

fn delayed_interval(next_tick: Instant, period: Duration) -> tokio::time::Interval {
    let mut ticks = interval_at(next_tick, period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticks
}

#[cfg(test)]
mod tests {
    use super::{LeaseError, with_lease};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::time::{Instant, sleep};

    #[tokio::test]
    async fn lease_loss_cancels_an_effect_when_renewal_outlives_the_lease() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let effect_completed = Arc::new(AtomicBool::new(false));
        let completed = Arc::clone(&effect_completed);
        let renew = |_expires_at: i64| async {
            sleep(Duration::from_millis(200)).await;
            Ok::<bool, String>(true)
        };
        let effect = async move {
            sleep(Duration::from_millis(250)).await;
            completed.store(true, Ordering::SeqCst);
            Ok::<u8, String>(7)
        };
        let started = Instant::now();
        let outcome = with_lease(120, renew, effect).await;
        assert!(matches!(outcome, Err(LeaseError::Lease(_))));
        assert!(!effect_completed.load(Ordering::SeqCst));
        assert!(started.elapsed() < Duration::from_millis(230));
    }

    #[tokio::test]
    async fn stale_completion_cannot_win_a_ready_effect_race() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let completed = Arc::new(AtomicBool::new(false));
        let effect_completed = Arc::clone(&completed);
        let renewal_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&renewal_calls);
        let renew = move |_expires_at: i64| {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok::<bool, String>(false)
            }
        };
        let renew_ready = Arc::clone(&renewal_calls);
        let effect = async move {
            while renew_ready.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            effect_completed.store(true, Ordering::SeqCst);
            Ok::<u8, String>(7)
        };

        let outcome = with_lease(3, renew, effect).await;

        assert!(matches!(outcome, Err(LeaseError::Lease(_))));
        assert!(!completed.load(Ordering::SeqCst));
        assert_eq!(renewal_calls.load(Ordering::SeqCst), 1);
    }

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
