//! `#withLease` of `rules/dispatcher.js`: renews a dispatch lease every `lease_ms / 3` while an
//! effect runs. A renewal that is refused or fails is remembered and the effect still runs to its
//! end. A renewal in flight when the effect ends is awaited, never cancelled. The lease failure is
//! reported only when the effect itself succeeded, as the JS rethrow does.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::time::{Instant, interval_at};

/// Why a lease stopped being renewed while the effect ran.
#[derive(Debug)]
pub enum LeaseFailure<R> {
    /// The renewal ran and the store refused it.
    Lost,
    /// The renewal itself failed.
    Renewal(R),
}

/// The outcome of `with_lease` when it does not return the effect's value.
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

/// Renews through `renew(expires_at_ms)` every `lease_ms / 3` while `effect` runs, then reports
/// the effect's result, or the last lease failure if the effect succeeded.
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
    let period = Duration::from_millis(u64::try_from((lease_ms / 3).max(0)).unwrap_or(0));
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
    let mut failure = None;
    loop {
        let ticked = tokio::select! {
            _ = ticks.tick() => true,
            _ = &mut stop => false,
        };
        if !ticked {
            return failure;
        }
        failure = match renew(now_ms() + lease_ms).await {
            Ok(true) => failure,
            Ok(false) => Some(LeaseFailure::Lost),
            Err(error) => Some(LeaseFailure::Renewal(error)),
        };
    }
}
