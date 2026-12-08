//! `with_lease` renews on a timer while an effect runs, with the failure rules of the shipped
//! `#withLease` (`rules/dispatcher.js`). The same five outcomes were captured from the shipped
//! class under Node 20 at the real 30 s lease (see MAP.md); this file asserts them at a scaled-down

use mastra_pg::factory_dispatch_lease_renewal::{LeaseError, LeaseFailure, with_lease};
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error>>;

const LEASE_MS: i64 = 60;

async fn nap(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

#[tokio::test]
async fn quick_effect_never_renews() -> TestResult {
    let renewals = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&renewals);
    let renew = move |_expires_at: i64| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok::<bool, String>(true)
        }
    };
    let outcome = with_lease(LEASE_MS, renew, async { Ok::<u8, String>(7) }).await;
    assert!(matches!(outcome, Ok(7)), "got {outcome:?}");
    assert_eq!(renewals.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn long_effect_renews_about_every_third_of_lease() -> TestResult {
    let renewals = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&renewals);
    let renew = move |_expires_at: i64| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok::<bool, String>(true)
        }
    };
    let effect = async {
        nap(200).await;
        Ok::<(), String>(())
    };
    with_lease(LEASE_MS, renew, effect)
        .await
        .map_err(|e| format!("{e:?}"))?;
    let count = renewals.load(Ordering::SeqCst);
    assert!(
        (4..=12).contains(&count),
        "expected about 10 renewals in 200 ms at 20 ms period, got {count}"
    );
    Ok(())
}

#[tokio::test]
async fn refused_renewal_reports_lost_after_effect_finishes() -> TestResult {
    let finished = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&finished);
    let renew = |_expires_at: i64| async { Ok::<bool, String>(false) };
    let effect = async move {
        nap(70).await;
        flag.store(true, Ordering::SeqCst);
        Ok::<(), String>(())
    };
    let outcome = with_lease(LEASE_MS, renew, effect).await;
    assert!(
        finished.load(Ordering::SeqCst),
        "effect must run to its end"
    );
    assert!(
        matches!(outcome, Err(LeaseError::Lease(LeaseFailure::Lost))),
        "got {outcome:?}"
    );
    Ok(())
}

#[tokio::test]
async fn failed_renewal_is_reported_with_its_error() -> TestResult {
    let renew = |_expires_at: i64| async { Err::<bool, String>("db down".to_owned()) };
    let effect = async {
        nap(70).await;
        Ok::<(), String>(())
    };
    let outcome = with_lease(LEASE_MS, renew, effect).await;
    match outcome {
        Err(LeaseError::Lease(LeaseFailure::Renewal(message))) => assert_eq!(message, "db down"),
        other => return Err(format!("expected renewal failure, got {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn effect_error_wins_over_lost_lease() -> TestResult {
    let renew = |_expires_at: i64| async { Ok::<bool, String>(false) };
    let effect = async {
        nap(70).await;
        Err::<(), String>("effect boom".to_owned())
    };
    let outcome = with_lease(LEASE_MS, renew, effect).await;
    match outcome {
        Err(LeaseError::Effect(message)) => assert_eq!(message, "effect boom"),
        other => return Err(format!("expected effect error, got {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn renewal_in_flight_when_effect_ends_is_awaited() -> TestResult {
    let landed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&landed);
    let renew = move |_expires_at: i64| {
        let flag = Arc::clone(&flag);
        async move {
            nap(60).await;
            flag.store(true, Ordering::SeqCst);
            Ok::<bool, String>(true)
        }
    };
    let effect = async {
        nap(30).await;
        Ok::<(), String>(())
    };
    with_lease(LEASE_MS, renew, effect)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(
        landed.load(Ordering::SeqCst),
        "the renewal started before the effect ended must finish before return"
    );
    Ok(())
}
