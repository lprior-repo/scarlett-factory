use std::sync::atomic::{AtomicU64, Ordering};

use scarlett_runtime::pg::workflow_owner_leases::{
    claim_run_ownership, get_run_ownership, get_run_ownerships, release_run_ownership,
    renew_run_ownership,
};
use tokio::sync::Barrier;

#[path = "support/mod.rs"]
mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
fn run_id() -> String {
    format!(
        "workflow-owner-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn claims_fences_force_expiry_renewal_release_and_reads_match_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id();
    let missing_stale = claim_run_ownership(&pool, &id, "owner-a", 60_000, true, Some(1)).await?;
    assert!(!missing_stale.acquired);
    assert_eq!(missing_stale.record, None);
    let initial = claim_run_ownership(&pool, &id, "owner-a", 60_000, false, Some(0)).await?;
    assert!(initial.acquired);
    let first = initial
        .record
        .ok_or("successful initial claim has a record")?;
    assert!(first.generation >= 1);
    assert_eq!(first.owner_id, "owner-a");
    assert!(first.live);
    assert!(first.lease_expires_at.is_some());

    let stale = claim_run_ownership(
        &pool,
        &id,
        "owner-b",
        60_000,
        true,
        Some(first.generation - 1),
    )
    .await?;
    assert!(!stale.acquired);
    assert_eq!(
        stale.record.as_ref().map(|record| record.generation),
        Some(first.generation)
    );
    let live =
        claim_run_ownership(&pool, &id, "owner-b", 60_000, false, Some(first.generation)).await?;
    assert!(!live.acquired);
    assert_eq!(
        live.record.as_ref().map(|record| record.owner_id.as_str()),
        Some("owner-a")
    );

    let forced = claim_run_ownership(&pool, &id, "owner-b", 60_000, true, None).await?;
    assert!(forced.acquired);
    let second = forced
        .record
        .ok_or("successful forced claim has a record")?;
    assert_eq!(second.generation, first.generation + 1);
    assert_eq!(second.owner_id, "owner-b");
    assert!(!release_run_ownership(&pool, &id, first.generation, "owner-a").await?);

    let renewed = renew_run_ownership(&pool, &id, second.generation, "owner-b", 60_000).await?;
    assert!(renewed.renewed);
    assert!(renewed.record.as_ref().is_some_and(|record| record.live));

    sqlx::query("UPDATE public.scarlett_workflow_run_owners SET \"leaseExpiresAt\" = 4000000000000 WHERE \"runId\" = $1")
        .bind(&id)
        .execute(&pool)
        .await?;
    let future = get_run_ownership(&pool, &id)
        .await?
        .ok_or("seeded row exists")?;
    assert!(future.live);
    let future_blocked = claim_run_ownership(
        &pool,
        &id,
        "owner-c",
        60_000,
        false,
        Some(second.generation),
    )
    .await?;
    assert!(!future_blocked.acquired);

    sqlx::query(
        "UPDATE public.scarlett_workflow_run_owners SET \"leaseExpiresAt\" = 0 WHERE \"runId\" = $1",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let expired = get_run_ownership(&pool, &id)
        .await?
        .ok_or("seeded row exists")?;
    assert!(!expired.live);
    assert_eq!(expired.lease_expires_at, Some(0));
    let takeover = claim_run_ownership(
        &pool,
        &id,
        "owner-c",
        60_000,
        false,
        Some(second.generation),
    )
    .await?;
    assert!(takeover.acquired);
    let third = takeover.record.ok_or("expired claim has a record")?;
    assert_eq!(third.generation, second.generation + 1);
    assert!(third.live);

    assert!(release_run_ownership(&pool, &id, third.generation, "owner-c").await?);
    assert!(release_run_ownership(&pool, &id, third.generation, "owner-c").await?);
    let released = get_run_ownership(&pool, &id)
        .await?
        .ok_or("released row is retained")?;
    assert_eq!(released.lease_expires_at, None);
    assert!(!released.live);
    let failed_renewal =
        renew_run_ownership(&pool, &id, third.generation, "owner-c", 60_000).await?;
    assert!(!failed_renewal.renewed);
    assert_eq!(failed_renewal.record, Some(released.clone()));
    let batch =
        get_run_ownerships(&pool, &[id.clone(), id.clone(), "not-present".to_owned()]).await?;
    assert_eq!(batch.len(), 1);
    assert_eq!(batch.get(&id), Some(&released));
    assert!(get_run_ownerships(&pool, &[]).await?.is_empty());
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1")
        .bind(&id)
        .execute(&pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn renewal_rejects_expired_current_and_stale_generations()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id();
    let initial = claim_run_ownership(&pool, &id, "owner-a", 60_000, false, Some(0)).await?;
    assert!(initial.acquired);
    let first = initial
        .record
        .ok_or("successful initial claim has a record")?;

    let stale_while_live =
        renew_run_ownership(&pool, &id, first.generation - 1, "owner-a", 60_000).await?;
    assert!(!stale_while_live.renewed);
    assert_eq!(stale_while_live.record, Some(first.clone()));

    let current = renew_run_ownership(&pool, &id, first.generation, "owner-a", 60_000).await?;
    assert!(current.renewed);
    let renewed = current.record.ok_or("successful renewal has a record")?;
    assert_eq!(renewed.generation, first.generation);
    assert!(renewed.live);

    sqlx::query(
        "UPDATE public.scarlett_workflow_run_owners SET \"leaseExpiresAt\" = 0 WHERE \"runId\" = $1",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let expired = get_run_ownership(&pool, &id)
        .await?
        .ok_or("seeded row exists")?;
    assert_eq!(expired.generation, first.generation);
    assert_eq!(expired.lease_expires_at, Some(0));
    assert!(!expired.live);

    let expired_current =
        renew_run_ownership(&pool, &id, first.generation, "owner-a", 60_000).await?;
    assert!(!expired_current.renewed);
    assert_eq!(expired_current.record, Some(expired));

    let takeover =
        claim_run_ownership(&pool, &id, "owner-b", 60_000, false, Some(first.generation)).await?;
    assert!(takeover.acquired);
    let second = takeover.record.ok_or("successful takeover has a record")?;
    assert_eq!(second.generation, first.generation + 1);
    assert_eq!(second.owner_id, "owner-b");

    let stale_after_takeover =
        renew_run_ownership(&pool, &id, first.generation, "owner-a", 60_000).await?;
    assert!(!stale_after_takeover.renewed);
    assert_eq!(stale_after_takeover.record, Some(second));

    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1")
        .bind(&id)
        .execute(&pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn simultaneous_initial_claims_have_one_generation_zero_winner()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = support::pool().await?;
    let id = run_id();
    let barrier = std::sync::Arc::new(Barrier::new(3));
    let first_pool = pool.clone();
    let first_id = id.clone();
    let first_barrier = barrier.clone();
    let first = tokio::spawn(async move {
        first_barrier.wait().await;
        claim_run_ownership(&first_pool, &first_id, "racer-a", 60_000, true, Some(0)).await
    });
    let second_pool = pool.clone();
    let second_id = id.clone();
    let second_barrier = barrier.clone();
    let second = tokio::spawn(async move {
        second_barrier.wait().await;
        claim_run_ownership(&second_pool, &second_id, "racer-b", 60_000, true, Some(0)).await
    });
    barrier.wait().await;
    let first_result = first.await??;
    let second_result = second.await??;
    assert_ne!(first_result.acquired, second_result.acquired);
    let (winner, loser) = if first_result.acquired {
        (first_result.record, second_result.record)
    } else {
        (second_result.record, first_result.record)
    };
    let winner = winner.ok_or("winner has ownership record")?;
    assert!(winner.generation > 0 && winner.live);
    assert_eq!(loser.as_ref(), Some(&winner));
    assert_eq!(get_run_ownership(&pool, &id).await?, Some(winner));
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1")
        .bind(&id)
        .execute(&pool)
        .await?;
    Ok(())
}
