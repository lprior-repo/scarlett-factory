//! Local factorial trial, not a production dispatcher or model benchmark. Identical
//! quiet/burst arrivals, alternating covered/missed wake sources, scaled 5ms poll.
//! Measure claim return and same-process worker acceptance after delivery commit;
//! no cross-host clock comparison is made.
#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod schema;
use scarlett_runtime::pg::{
    factory_dispatch_lease_renewal::with_lease,
    factory_dispatch_leases::{
        DecisionClaim, LeaseClaim, LeaseIdentity, claim_deferred_decisions,
        complete_deferred_decision, renew_deferred_decision,
    },
};
use serde_json::json;
use sqlx::{PgPool, postgres::PgListener};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;
type Trial = Result<(), Box<dyn Error>>;

fn percentiles(samples: &mut [u128]) -> [Option<u128>; 3] {
    samples.sort_unstable();
    [50, 95, 99]
        .map(|p| (!samples.is_empty()).then(|| samples[(samples.len() * p).div_ceil(100) - 1]))
}

struct WorkerDelivery {
    supported: bool,
    response: oneshot::Sender<WorkerResponse>,
}

enum WorkerResponse {
    Accepted(Instant),
    Rejected,
}

async fn local_worker(mut deliveries: mpsc::Receiver<WorkerDelivery>) {
    while let Some(delivery) = deliveries.recv().await {
        let response = if delivery.supported {
            WorkerResponse::Accepted(Instant::now())
        } else {
            WorkerResponse::Rejected
        };
        if delivery.response.send(response).is_err() {
            break;
        }
    }
}

async fn replay(
    pool: &PgPool,
    listener: &mut PgListener,
    channel: &str,
    count: usize,
    full: bool,
    limit: i64,
) -> Trial {
    let mut claim_samples = Vec::with_capacity(count * 4);
    let mut worker_accept_samples = Vec::with_capacity(count * 4);
    let (delivery_tx, delivery_rx) = mpsc::channel::<WorkerDelivery>(count);
    let worker = tokio::spawn(local_worker(delivery_rx));
    let mut claim_attempts = 0;
    let mut claims = 0;
    let mut grants = 0;
    let mut worker_accepted = 0;
    let mut worker_rejected = 0;
    let mut worker_missing = 0;
    let mut unclaimed = 0;
    let mut polls = 0;
    let start = Instant::now();
    for arrival in 0..4 {
        let mut tx = pool.begin().await?;
        sqlx::query("INSERT INTO factory_deferred_decisions (id,org_id,factory_project_id,evaluation_id,idempotency_key,causal_chain,decision,status,attempts,available_at,created_at,updated_at)
        SELECT md5(i::text)::uuid,'org','project','eval',i::text,'[\"x\"]','{\"type\":\"invokeSkill\"}','pending',0,date_trunc('milliseconds',now()),now(),now() FROM generate_series(1,$1) i")
            .bind(count as i32).execute(&mut *tx).await?;
        if full || arrival % 2 == 0 {
            sqlx::query("SELECT pg_notify($1,$2)")
                .bind(channel)
                .bind(arrival.to_string())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        let arrival_committed_at = Instant::now();
        if full || arrival % 2 == 0 {
            let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
            assert_eq!(notice.payload(), arrival.to_string());
        } else {
            // Replay distinct phases of the scaled poll clock rather than
            // charging every missed notification an entire polling period.
            let poll_at = arrival_committed_at
                + Duration::from_micros(if arrival == 1 { 1250 } else { 3750 });
            tokio::time::sleep_until(poll_at.into()).await;
            polls += 1;
        }
        let mut seen = vec![false; count];
        let mut remaining = count;
        while remaining > 0 {
            let now = chrono::Utc::now().timestamp_millis();
            claim_attempts += 1;
            let mut claim_tx = pool.begin().await?;
            let rows = claim_deferred_decisions(
                &mut *claim_tx,
                DecisionClaim {
                    lease: LeaseClaim {
                        owner_id: "trial",
                        now_ms: now,
                        lease_expires_at_ms: now + 30000,
                        limit,
                    },
                    lane: None,
                },
            )
            .await?;
            claim_tx.commit().await?;
            // Timestamp locally after the durable claim commit, then hand the
            // resulting deliveries to this same-host worker for acceptance.
            let delivery_committed_at = Instant::now();
            let claim_elapsed = delivery_committed_at
                .duration_since(arrival_committed_at)
                .as_micros();
            assert!(rows.len() <= remaining && rows.len() <= limit as usize);
            if rows.is_empty() {
                break;
            }
            claims += 1;
            remaining -= rows.len();
            grants += rows.len();
            for row in rows {
                let index = row.idempotency_key.parse::<usize>()? - 1;
                assert!(
                    !std::mem::replace(&mut seen[index], true),
                    "duplicate grant"
                );
                claim_samples.push(claim_elapsed);
                let lease = LeaseIdentity {
                    id: &row.id,
                    org_id: &row.org_id,
                    factory_project_id: &row.factory_project_id,
                    owner_id: row.lease_owner.as_deref().ok_or("missing lease")?,
                };
                let (response_tx, response_rx) = oneshot::channel();
                let supported = row.decision.get("type").and_then(serde_json::Value::as_str)
                    == Some("invokeSkill");
                if delivery_tx
                    .send(WorkerDelivery {
                        supported,
                        response: response_tx,
                    })
                    .await
                    .is_err()
                {
                    worker_missing += 1;
                    continue;
                }
                let response = match tokio::time::timeout(Duration::from_secs(2), response_rx).await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(_)) | Err(_) => {
                        worker_missing += 1;
                        continue;
                    }
                };
                let WorkerResponse::Accepted(accepted_at) = response else {
                    worker_rejected += 1;
                    continue;
                };
                worker_accepted += 1;
                let accepted_after_commit = accepted_at
                    .checked_duration_since(delivery_committed_at)
                    .ok_or("worker acceptance preceded committed delivery")?;
                worker_accept_samples.push(accepted_after_commit.as_micros());
                complete_deferred_decision(pool, lease, now)
                    .await?
                    .ok_or("lost settlement")?;
            }
        }
        let missing_claims = seen.iter().filter(|&&was_seen| !was_seen).count();
        assert_eq!(missing_claims, remaining, "claim accounting diverged");
        unclaimed += missing_claims;
        sqlx::query("DELETE FROM factory_deferred_decisions")
            .execute(pool)
            .await?;
    }
    drop(delivery_tx);
    worker.await?;
    let claim_us = percentiles(&mut claim_samples);
    let committed_delivery_to_accept_us = percentiles(&mut worker_accept_samples);
    assert_eq!(grants, worker_accepted + worker_rejected + worker_missing);
    assert_eq!(grants + unclaimed, count * 4);
    println!(
        "{}",
        json!({
            "scope": "same-host local worker; no cross-host timing",
            "logical_arrivals": count,
            "full_commit_wakes": full,
            "batch_limit": limit,
            "claim_attempts": claim_attempts,
            "claims": claims,
            "polls": polls,
            "grants": grants,
            "unclaimed": unclaimed,
            "worker_accepted": worker_accepted,
            "worker_rejected": worker_rejected,
            "worker_missing": worker_missing,
            "claim_us": claim_us,
            "committed_delivery_to_accept_us": committed_delivery_to_accept_us,
            "wall_us": start.elapsed().as_micros()
        })
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL; run with --nocapture"]
async fn committed_wakes_and_batch_sizes() -> Trial {
    let url = schema::disposable_test_url()?;
    let channel = format!("trial_{}", Uuid::new_v4().simple());
    let mut listener = PgListener::connect(&url).await?;
    listener.listen(&channel).await?;
    let (pool, name) = schema::fresh_factory_pool(&channel).await?;
    let result: Trial = async {
        for count in [1, 8, 32, 100] {
            for (full, limit) in [(false, 1), (true, 1), (false, 8), (true, 8)] {
                replay(&pool, &mut listener, &channel, count, full, limit).await?;
            }
        }
        Ok(())
    }
    .await;
    schema::drop_factory_schema(pool, &name).await?;
    result
}

#[tokio::test]
#[ignore = "requires SCARLETT_PARITY_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dropped_wake_fallback_keeps_claim_renewed_until_worker_finishes() -> Trial {
    let url = schema::disposable_test_url()?;
    let channel = format!("renew_{}", Uuid::new_v4().simple());
    let mut listener = PgListener::connect(&url).await?;
    listener.listen(&channel).await?;
    schema::with_factory_pool("renew-missed-wake", move |pool, _schema| async move {
        let id = Uuid::new_v4().to_string();
        let now = chrono::Utc::now().timestamp_millis();
        let mut insert = pool.begin().await?;
        sqlx::query(
            "INSERT INTO factory_deferred_decisions
             (id,org_id,factory_project_id,evaluation_id,idempotency_key,causal_chain,decision,
              status,attempts,available_at,created_at,updated_at)
             VALUES ($1::uuid,'org','project','eval','dropped-wake','[]',
                     '{\"type\":\"invokeSkill\"}','pending',0,
                     to_timestamp($2::float8 / 1000),clock_timestamp(),clock_timestamp())",
        )
        .bind(&id)
        .bind(now as f64)
        .execute(&mut *insert)
        .await?;
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(&channel)
            .bind(&id)
            .execute(&mut *insert)
            .await?;
        insert.commit().await?;

        let dropped = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
        assert_eq!(dropped.payload(), id);
        drop(dropped);
        tokio::time::sleep(Duration::from_millis(25)).await;

        const LEASE_MS: i64 = 1_200;
        let owner = "polling-worker";
        let claim_now = chrono::Utc::now().timestamp_millis();
        let mut claim_tx = pool.begin().await?;
        let mut rows = claim_deferred_decisions(
            &mut *claim_tx,
            DecisionClaim {
                lease: LeaseClaim {
                    owner_id: owner,
                    now_ms: claim_now,
                    lease_expires_at_ms: claim_now + LEASE_MS,
                    limit: 1,
                },
                lane: None,
            },
        )
        .await?;
        claim_tx.commit().await?;
        let row = rows
            .pop()
            .ok_or("polling fallback did not claim the notified decision")?;
        let owner_token = row
            .lease_owner
            .as_deref()
            .ok_or("claim omitted lease token")?;
        let identity = LeaseIdentity {
            id: &row.id,
            org_id: &row.org_id,
            factory_project_id: &row.factory_project_id,
            owner_id: owner_token,
        };
        let renew_pool = pool.clone();
        let renew = move |expires_at_ms| {
            let pool = renew_pool.clone();
            async move {
                renew_deferred_decision(
                    &pool,
                    identity,
                    expires_at_ms,
                    chrono::Utc::now().timestamp_millis(),
                )
                .await
            }
        };
        let effect_pool = pool.clone();
        let effect = async move {
            tokio::time::sleep(Duration::from_millis(1_250)).await;
            let rival_now = chrono::Utc::now().timestamp_millis();
            let mut rival_tx = effect_pool.begin().await?;
            let rival_rows = claim_deferred_decisions(
                &mut *rival_tx,
                DecisionClaim {
                    lease: LeaseClaim {
                        owner_id: "rival-worker",
                        now_ms: rival_now,
                        lease_expires_at_ms: rival_now + LEASE_MS,
                        limit: 1,
                    },
                    lane: None,
                },
            )
            .await?;
            rival_tx.commit().await?;
            assert!(
                rival_rows.is_empty(),
                "another worker reclaimed the lease after its original deadline despite renewal"
            );
            tokio::time::sleep(Duration::from_millis(150)).await;
            Ok::<(), sqlx::Error>(())
        };
        let outcome = with_lease(LEASE_MS, renew, effect).await;
        assert!(
            outcome.is_ok(),
            "lease renewal or worker execution failed: {outcome:?}"
        );

        let comfortably_unexpired: bool = sqlx::query_scalar(
            "SELECT lease_expires_at > clock_timestamp() + interval '100 milliseconds'
             FROM factory_deferred_decisions WHERE id = $1::uuid AND status = 'leased'",
        )
        .bind(&row.id)
        .fetch_one(&pool)
        .await?;
        assert!(
            comfortably_unexpired,
            "renewed lease was not durably extended"
        );
        complete_deferred_decision(&pool, identity, chrono::Utc::now().timestamp_millis())
            .await?
            .ok_or("renewed worker could not settle its decision")?;
        Ok::<(), Box<dyn Error>>(())
    })
    .await?;
    Ok(())
}
