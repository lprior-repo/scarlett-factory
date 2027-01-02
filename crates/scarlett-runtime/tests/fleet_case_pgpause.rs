#[path = "pg/support/factory_schema.rs"]
mod factory_schema;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{
    FleetReservation, PromotionOutcome, ReservationState, ReserveOutcome, ReserveRequest,
    TerminalOutcome, ensure_fleet_schema_in, get_reservation, intake_pause,
    observe_provider_running, promote, release, renew, reserve, set_intake_paused,
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::error::Error;
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error>>;

fn policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(8, 99, ResourceBudget::UNLIMITED)
}

fn request<'a>(reservation_id: &'a str, work_id: &'a str, owner_id: &'a str) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id,
        work_id,
        owner_id,
        repo_id: "pause-repo",
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge {
            builds: 1,
            gpu_slots: 1,
            memory_bytes: 16,
            disk_bytes: 32,
        },
        reserved_slots: 1,
        lease_ms: 30_000,
    }
}

async fn independent_pool(schema: &str) -> Result<PgPool, Box<dyn Error>> {
    let url = factory_schema::disposable_test_url()?;
    let search_path = schema.to_owned();
    Ok(PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |connection, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?)
}

fn reserved(outcome: ReserveOutcome) -> Result<FleetReservation, Box<dyn Error>> {
    match outcome {
        ReserveOutcome::Granted(reservation) => Ok(reservation),
        other => Err(format!("expected reservation, received {other:?}").into()),
    }
}

async fn wait_for_blocked_backend(pool: &PgPool, blocker_pid: i32) -> Result<i32, Box<dyn Error>> {
    let blocked_pid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked_pid: Option<i32> = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity
                 WHERE wait_event_type = 'Lock'
                   AND $1 = ANY(pg_blocking_pids(pid))
                   AND query LIKE '%fleet_state%'
                 LIMIT 1",
            )
            .bind(blocker_pid)
            .fetch_optional(pool)
            .await?;
            if let Some(blocked_pid) = blocked_pid {
                return Ok::<i32, sqlx::Error>(blocked_pid);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(blocked_pid)
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn queue_position_uses_live_waiters_and_full_ordering_tie_breaker() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetqueueposition").await?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;
        set_intake_paused(&pool, &schema, true, "queue-test", Some("position regression")).await?;

        for (reservation, work, owner) in [
            ("queue-a", "queue-work-a", "queue-owner-a"),
            ("queue-b", "queue-work-b", "queue-owner-b"),
            ("queue-c", "queue-work-c", "queue-owner-c"),
            ("queue-d", "queue-work-d", "queue-owner-d"),
            ("queue-e", "queue-work-e", "queue-owner-e"),
            ("queue-f", "queue-work-f", "queue-owner-f"),
        ] {
            assert!(matches!(
                reserve(&pool, &schema, request(reservation, work, owner)).await?,
                ReserveOutcome::Waiting(_)
            ));
        }
        sqlx::query(&format!(
            "UPDATE {schema}.scarlett_fleet_waiting SET first_seen_ms=100,role=CASE work_id WHEN 'queue-work-a' THEN 'a' WHEN 'queue-work-b' THEN 'a' WHEN 'queue-work-c' THEN 'builder' WHEN 'queue-work-d' THEN 'builder' WHEN 'queue-work-e' THEN 'builder' WHEN 'queue-work-f' THEN 'builder' ELSE 'm' END,repo_id=CASE work_id WHEN 'queue-work-c' THEN 'a' WHEN 'queue-work-b' THEN 'z' ELSE 'pause-repo' END,expires_at_ms=CASE WHEN work_id='queue-work-a' THEN 0 ELSE expires_at_ms END;"
        )).execute(&pool).await?;

        let position = reserve(
            &pool,
            &schema,
            request("queue-f", "queue-work-f", "queue-owner-f"),
        ).await?;
        let position = match position {
            ReserveOutcome::Waiting(position) => position,
            outcome => return Err(format!("paused work should remain queued: {outcome:?}").into()),
        };
        assert_eq!(position.first_seen_ms, 100);
        assert_eq!(position.position, 5, "expired waiters do not count; role, repo, and work-ID ties follow backlog ordering");
        assert!(position.last_seen_ms >= position.first_seen_ms);
        Ok(())
    }.await;
    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn concurrent_pause_and_reserve_preserve_existing_leases_across_restart_and_stop_new_intake()
-> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetpgpause").await?;
    let restarted_pool = match independent_pool(&schema).await {
        Ok(pool) => pool,
        Err(error) => {
            factory_schema::drop_factory_schema(pool, &schema).await?;
            return Err(error);
        }
    };

    let result: TestResult = async {
        let initial_policy = policy()?;
        ensure_fleet_schema_in(&pool, &schema, initial_policy).await?;
        let existing_reserved = reserved(
            reserve(
                &pool,
                &schema,
                request("before-pause", "work-before-pause", "owner-before-pause"),
            )
            .await?,
        )?;
        assert_eq!(existing_reserved.state, ReservationState::Reserved);
        let existing_running = reserved(
            reserve(
                &pool,
                &schema,
                request("running-before-pause", "running-work-before-pause", "running-owner-before-pause"),
            )
            .await?,
        )?;
        let existing_running = match promote(
            &pool,
            &schema,
            &existing_running.fence,
            "worker-before-pause",
            "provider-run-before-pause",
        )
        .await?
        {
            PromotionOutcome::Promoted(reservation) => reservation,
            PromotionOutcome::Rejected(reason) => {
                return Err(format!("fixture reservation was rejected before pause: {reason:?}").into());
            }
        };
        assert_eq!(existing_running.state, ReservationState::Running);
        assert!(observe_provider_running(
            &pool, &schema, &existing_running.fence, "worker-before-pause", "provider-run-before-pause", 30_000,
        ).await?);

        let mut pause_tx = pool.begin().await?;
        let pause_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *pause_tx)
            .await?;
        sqlx::query(&format!(
            "SELECT singleton_id FROM \"{schema}\".\"fleet_state\" WHERE singleton_id=TRUE FOR UPDATE"
        ))
        .fetch_one(&mut *pause_tx)
        .await?;
        sqlx::query(&format!(
            "UPDATE \"{schema}\".\"fleet_state\" \
             SET intake_paused=TRUE, pause_actor=$1, pause_reason=$2, \
                 pause_updated_at_ms=(EXTRACT(EPOCH FROM clock_timestamp())*1000)::bigint \
             WHERE singleton_id=TRUE"
        ))
        .bind("acceptance-operator")
        .bind("pause race")
        .execute(&mut *pause_tx)
        .await?;

        let contender = tokio::spawn({
            let restarted_pool = restarted_pool.clone();
            let schema = schema.clone();
            async move {
                reserve(
                    &restarted_pool,
                    &schema,
                    request("racing-reservation", "racing-work", "racing-owner"),
                )
                .await
            }
        });
        let contender_pid = match wait_for_blocked_backend(&restarted_pool, pause_pid).await
        {
            Ok(pid) => pid,
            Err(error) => {
                pause_tx.rollback().await?;
                contender.abort();
                let _ = contender.await;
                return Err(error);
            }
        };
        let still_blocked: bool = sqlx::query_scalar(
            "SELECT wait_event_type = 'Lock' AND $1 = ANY(pg_blocking_pids(pid))
                   AND query LIKE '%fleet_state%'
             FROM pg_stat_activity WHERE pid=$2",
        )
        .bind(pause_pid)
        .bind(contender_pid)
        .fetch_optional(&restarted_pool)
        .await?
        .unwrap_or(false);
        assert!(still_blocked, "reserve contender must remain blocked on pause state until commit");
        pause_tx.commit().await?;
        let race_admission = contender.await??;
        assert!(matches!(race_admission, ReserveOutcome::Waiting(_)));
        let racing_reservation = get_reservation(&restarted_pool, &schema, "racing-reservation").await?;
        assert!(racing_reservation.is_none(), "paused reserve must queue work without creating a lease");

        ensure_fleet_schema_in(&restarted_pool, &schema, initial_policy).await?;
        let durable_pause = intake_pause(&restarted_pool, &schema).await?;
        assert!(durable_pause.paused, "a runtime restart must not clear global pause state");
        assert_eq!(durable_pause.actor.as_deref(), Some("acceptance-operator"));
        assert_eq!(durable_pause.reason.as_deref(), Some("pause race"));
        let operator_pause = set_intake_paused(
            &restarted_pool,
            &schema,
            true,
            "acceptance-operator",
            Some("pause race"),
        )
        .await?;
        assert!(operator_pause.paused);
        assert!(
            matches!(
                reserve(
                    &restarted_pool,
                    &schema,
                    request("after-durable-pause", "work-after-pause", "owner-after-pause"),
                )
                .await?,
                ReserveOutcome::Waiting(_)
            ),
            "no reservation lease may be granted after the paused state commits"
        );

        assert!(
            renew(&restarted_pool, &schema, &existing_reserved.fence, 30_000).await?,
            "pause must preserve an existing reservation lease across restart"
        );
        assert!(
            renew(&restarted_pool, &schema, &existing_running.fence, 30_000).await?,
            "pause must preserve an existing running lease across restart"
        );
        let promotion = promote(
            &restarted_pool,
            &schema,
            &existing_reserved.fence,
            "worker-after-pause",
            "provider-run-after-pause",
        )
        .await?;
        let running = match promotion {
            PromotionOutcome::Promoted(reservation) => reservation,
            PromotionOutcome::Rejected(reason) => {
                return Err(format!("pause must not reject promotion of an existing reservation: {reason:?}").into());
            }
        };
        assert_eq!(running.state, ReservationState::Running);
        assert_eq!(running.fence.worker_id.as_deref(), Some("worker-after-pause"));
        assert!(renew(&pool, &schema, &running.fence, 30_000).await?);
        assert!(observe_provider_running(
            &pool, &schema, &running.fence, "worker-after-pause", "provider-run-after-pause", 30_000,
        ).await?);
        let mut stale_fence = running.fence.clone();
        stale_fence.generation += 1;
        assert!(release(&pool, &schema, &stale_fence, TerminalOutcome::Succeeded).await?.is_none());
        let heartbeat_count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {schema}.scarlett_fleet_worker_heartbeats WHERE reservation_id=$1 AND generation=$2"
        )).bind(&running.fence.reservation_id).bind(running.fence.generation).fetch_one(&pool).await?;
        assert_eq!(heartbeat_count, 1, "a stale generation fence cannot clear the active heartbeat");
        assert!(release(&pool, &schema, &running.fence, TerminalOutcome::Succeeded).await?.is_some());
        let heartbeat_count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {schema}.scarlett_fleet_worker_heartbeats WHERE reservation_id=$1 AND generation=$2"
        )).bind(&running.fence.reservation_id).bind(running.fence.generation).fetch_one(&pool).await?;
        assert_eq!(heartbeat_count, 0, "release removes the terminal generation's heartbeat");
        let peer_heartbeat_count: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {schema}.scarlett_fleet_worker_heartbeats WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&existing_running.fence.reservation_id)
        .bind(existing_running.fence.generation)
        .fetch_one(&pool)
        .await?;
        assert_eq!(peer_heartbeat_count, 1, "releasing one generation preserves an unrelated worker's heartbeat");

        assert!(
            matches!(
                reserve(
                    &pool,
                    &schema,
                    request("after-durable-pause", "work-after-pause", "owner-after-pause"),
                )
                .await?,
                ReserveOutcome::Waiting(_)
            ),
            "no reservation lease may be granted once the global pause is durable"
        );
        Ok(())
    }
    .await;

    restarted_pool.close().await;
    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
