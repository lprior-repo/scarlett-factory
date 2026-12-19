//! Local factorial trial, not a production dispatcher or model benchmark. Identical
//! quiet/burst arrivals, alternating covered/missed wake sources, scaled 5ms poll.
//! Measure through durable claim return; do not count claims as accepted changes.
#[allow(dead_code)]
#[path = "support/factory_schema.rs"]
mod schema;
use scarlett_runtime::pg::factory_dispatch_leases::{
    DecisionClaim, LeaseClaim, LeaseIdentity, claim_deferred_decisions, complete_deferred_decision,
};
use serde_json::json;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgListener},
};
use std::{
    error::Error,
    time::{Duration, Instant},
};
use uuid::Uuid;
type Trial = Result<(), Box<dyn Error>>;

async fn replay(
    pool: &PgPool,
    listener: &mut PgListener,
    channel: &str,
    count: usize,
    full: bool,
    limit: i64,
) -> Trial {
    let mut samples = Vec::with_capacity(count * 4);
    let mut claims = 0;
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
        let eligible = Instant::now();
        tx.commit().await?;
        if full || arrival % 2 == 0 {
            let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
            assert_eq!(notice.payload(), arrival.to_string());
        } else {
            // Replay distinct phases of the scaled poll clock rather than
            // charging every missed notification an entire polling period.
            let poll_at = eligible + Duration::from_micros(if arrival == 1 { 1250 } else { 3750 });
            tokio::time::sleep_until(poll_at.into()).await;
            polls += 1;
        }
        let mut seen = vec![false; count];
        let mut remaining = count;
        while remaining > 0 {
            let now = chrono::Utc::now().timestamp_millis();
            let rows = claim_deferred_decisions(
                pool,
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
            let elapsed = eligible.elapsed().as_micros();
            assert!(!rows.is_empty() && rows.len() <= remaining && rows.len() <= limit as usize);
            claims += 1;
            remaining -= rows.len();
            for row in rows {
                let index = row.idempotency_key.parse::<usize>()? - 1;
                assert!(
                    !std::mem::replace(&mut seen[index], true),
                    "duplicate grant"
                );
                samples.push(elapsed);
                let lease = LeaseIdentity {
                    id: &row.id,
                    org_id: &row.org_id,
                    factory_project_id: &row.factory_project_id,
                    owner_id: row.lease_owner.as_deref().ok_or("missing lease")?,
                };
                complete_deferred_decision(pool, lease, now)
                    .await?
                    .ok_or("lost settlement")?;
            }
        }
        assert!(seen.into_iter().all(|x| x));
        sqlx::query("DELETE FROM factory_deferred_decisions")
            .execute(pool)
            .await?;
    }
    samples.sort_unstable();
    let pct = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
    println!(
        "{}",
        json!({"logical_arrivals":count,"full_commit_wakes":full,"batch_limit":limit,"claims":claims,"polls":polls,"grants":samples.len(),"claim_us":[pct(50),pct(95),pct(99)],"wall_us":start.elapsed().as_micros()})
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable SCARLETT_PG_TEST_URL; run with --nocapture"]
async fn committed_wakes_and_batch_sizes() -> Trial {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    assert_eq!(url.parse::<PgConnectOptions>()?.get_host(), "127.0.0.1");
    let channel = format!("trial_{}", Uuid::new_v4().simple());
    let mut listener = PgListener::connect(&url).await?;
    listener.listen(&channel).await?;
    let (pool, name) = schema::fresh_factory_pool(&channel)
        .await?
        .ok_or("missing database")?;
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
