use scarlett_runtime::pg::factory_dispatch_lease_renewal::{LeaseError, LeaseFailure, with_lease};
use std::error::Error;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::time::Instant;

type TestResult = Result<(), Box<dyn Error>>;

const LEASE_MS: i64 = 60;

#[tokio::test(start_paused = true)]
async fn invalid_lease_never_starts_work() {
    for duration in [i64::MIN, -1, 0] {
        let outcome = with_lease(duration, |_| std::future::ready(Ok::<_, ()>(true)), async {
            panic!("effect started without a valid lease");
        })
        .await;
        assert!(matches!(
            outcome,
            Err::<(), _>(LeaseError::<(), ()>::Lease(LeaseFailure::Lost))
        ));
    }
    let result = with_lease(i64::MAX, |_| std::future::ready(Ok::<_, ()>(true)), async {
        Ok::<_, ()>(7)
    })
    .await;
    assert!(matches!(result, Ok(7)));
}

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

#[tokio::test(start_paused = true)]
async fn slow_renewal_does_not_burst_missed_ticks() -> TestResult {
    let renewal_starts = Arc::new(Mutex::new(Vec::new()));
    let recorded_starts = Arc::clone(&renewal_starts);
    let renewals = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&renewals);
    let renew = move |_expires_at: i64| {
        let counter = Arc::clone(&counter);
        let recorded_starts = Arc::clone(&recorded_starts);
        async move {
            let call = counter.fetch_add(1, Ordering::SeqCst);
            recorded_starts.lock().unwrap().push(Instant::now());
            if call == 0 {
                nap(25).await;
            }
            Ok::<bool, String>(true)
        }
    };
    let effect = async {
        nap(110).await;
        Ok::<(), String>(())
    };
    let task = tokio::spawn(with_lease(LEASE_MS, renew, effect));
    tokio::task::yield_now().await;
    for _ in 0..110 {
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
    let outcome = task.await?;
    assert!(matches!(outcome, Ok(())), "got {outcome:?}");
    let starts = renewal_starts.lock().unwrap();
    assert!(
        starts.len() >= 3,
        "the test must exercise renewals after a slow call"
    );
    assert!(
        starts[2].duration_since(starts[1]) >= Duration::from_millis(20),
        "after one overdue renewal, subsequent calls must not replay the remaining missed ticks: {starts:?}"
    );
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
async fn definitive_renewal_loss_cancels_effect_before_it_can_apply_stale_work() -> TestResult {
    use tokio::sync::oneshot;

    let (started_tx, started_rx) = oneshot::channel::<()>();
    let renew = |_expires_at: i64| async { Ok::<bool, String>(false) };
    let effect = async move {
        let _ = started_tx.send(());
        nap(70).await;
        Ok::<(), String>(())
    };

    let outcome = tokio::spawn(async move { with_lease(LEASE_MS, renew, effect).await });
    let _ = started_rx.await;
    let outcome = outcome.await?;
    assert!(
        matches!(outcome, Err(LeaseError::Lease(LeaseFailure::Lost))),
        "definitive lease loss must win even when the effect becomes ready: {outcome:?}"
    );
    Ok(())
}

async fn refused_renewal_cancels_effect_and_reports_lost() -> TestResult {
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
        !finished.load(Ordering::SeqCst),
        "a definitively stale effect must be cancelled"
    );
    assert!(
        matches!(outcome, Err(LeaseError::Lease(LeaseFailure::Lost))),
        "got {outcome:?}"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn failed_renewal_is_reported_with_its_error() -> TestResult {
    let renew = |_expires_at: i64| async { Err::<bool, String>("db down".to_owned()) };
    let effect = async {
        nap(30).await;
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
async fn effect_error_before_renewal_is_preserved() -> TestResult {
    let renew = |_expires_at: i64| async { Ok::<bool, String>(false) };
    let effect = async { Err::<(), String>("effect boom".to_owned()) };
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
            nap(25).await;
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

#[tokio::test]
async fn definitive_loss_stops_the_renewal_loop() -> TestResult {
    let renewals = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&renewals);
    let renew = move |_expires_at: i64| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok::<bool, String>(false)
        }
    };
    let effect = async {
        nap(300).await;
        Ok::<(), String>(())
    };
    let outcome = with_lease(LEASE_MS, renew, effect).await;
    assert!(
        matches!(outcome, Err(LeaseError::Lease(LeaseFailure::Lost))),
        "got {outcome:?}"
    );
    assert_eq!(
        renewals.load(Ordering::SeqCst),
        1,
        "a definitive loss must stop further renewal attempts instead of spinning"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn tiny_lease_floors_the_renewal_period_instead_of_spinning() -> TestResult {
    let renewals = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&renewals);
    let renew = move |_expires_at: i64| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok::<bool, String>(true)
        }
    };
    let task = tokio::spawn(async move {
        with_lease(2, renew, async {
            nap(120).await;
            Ok::<(), String>(())
        })
        .await
    });
    tokio::task::yield_now().await;
    for _ in 0..120 {
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
    let outcome = task.await?;
    assert!(matches!(outcome, Ok(())), "got {outcome:?}");
    let count = renewals.load(Ordering::SeqCst);
    assert!(
        (1..=400).contains(&count),
        "a 2 ms lease must renew at a floored 1 ms period, got {count} renewals in 120 ms"
    );
    Ok(())
}
