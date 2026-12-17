use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use factory_run_start::pending_start::PendingStart;
use mastra_contracts::factory_dispatch_policy::{DispatchLimits, SlotsInUse};
use mastra_contracts::factory_dispatch_settle::AttemptError;
use mastra_pg::factory_dispatch_cycle::CycleClaims;
use mastra_pg::factory_dispatch_leases::{
    DeferredDecisionRow, LeaseClaim, PendingStartRow, claim_pending_starts_for_org,
};
use mastra_pg::factory_dispatch_settle::{Admission, DecisionEffects};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use super::{LEASE_MS, PendingHandler, PendingStartDisposition, spawn_settlements, while_pending};
use crate::dispatcher::Dispatcher;
use crate::effects::SystemClock;
use crate::slots::SlotsLedger;

#[derive(Clone, Default)]
struct BlockingHandler {
    started: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

impl PendingHandler for BlockingHandler {
    fn run(
        &self,
        _record: PendingStart,
        _owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, factory_run_start::StartError>> + Send
    {
        let started = self.started.clone();
        let dropped = self.dropped.clone();
        async move {
            struct MarkDropped(Arc<AtomicBool>);
            impl Drop for MarkDropped {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            let _mark_dropped = MarkDropped(dropped);
            started.notify_one();
            std::future::pending().await
        }
    }
}

#[derive(Clone)]
struct Effects;
impl DecisionEffects for Effects {
    fn admit(
        &self,
        _row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<Admission, AttemptError>> + Send {
        std::future::ready(Ok(Admission::Execute))
    }

    fn prepare(
        &self,
        _row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        std::future::ready(Ok(()))
    }

    fn execute(
        &self,
        _row: &DeferredDecisionRow,
        _cycle_now_ms: i64,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        std::future::ready(Ok(()))
    }
}

#[tokio::test]
async fn shutdown_aborts_a_blocked_handler_and_releases_its_owned_slot() {
    let now = SystemClock::now_ms();
    let ledger = SlotsLedger::new();
    ledger.add_claims(SlotsInUse {
        run: 1,
        interactive: 0,
        bookkeeping: 0,
    });
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/dispatcher_unit")
        .expect("lazy PostgreSQL pool is valid");
    let dispatcher =
        Dispatcher::with_ledger("owner-a", pool, DispatchLimits::DEFAULT, ledger.clone());
    let handler = BlockingHandler::default();
    let mut in_flight = JoinSet::new();
    let wake = Arc::new(Notify::new());
    spawn_settlements(
        &mut in_flight,
        CycleClaims {
            pending_starts: vec![PendingStartRow {
                id: "start-1".to_owned(),
                org_id: "org-1".to_owned(),
                factory_project_id: "project-1".to_owned(),
                binding_id: "binding-1".to_owned(),
                kickoff_key: "kickoff-1".to_owned(),
                message: Some("start".to_owned()),
                status: "leased".to_owned(),
                attempts: 1,
                available_at_ms: now,
                lease_owner: Some("owner-a".to_owned()),
                lease_expires_at_ms: Some(now + super::LEASE_MS),
                created_at_ms: now,
                updated_at_ms: now,
            }],
            slots: SlotsInUse {
                run: 1,
                interactive: 0,
                bookkeeping: 0,
            },
            ..CycleClaims::default()
        },
        &dispatcher,
        &ledger,
        &wake,
        &Effects,
        &handler,
    );
    tokio::time::timeout(Duration::from_secs(1), handler.started.notified())
        .await
        .expect("handler started before shutdown");

    let mut report = super::ServeReport::default();
    super::drain_in_flight(&mut in_flight, Duration::from_millis(10), &mut report).await;

    assert!(report.shutdown_timed_out);
    assert_eq!(report.unresolved, 1);
    assert!(handler.dropped.load(Ordering::SeqCst));
    assert_eq!(ledger.snapshot(), SlotsInUse::default());
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn pending_queue_heartbeat_extends_stored_expiry_and_blocks_reclaim_until_expiry()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const ID: &str = "00000000-0000-4000-8000-000000000001";
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = pending_start_fixture(&url, ID).await?;
    let claim = |owner_id, now_ms| {
        claim_pending_starts_for_org(
            &pool,
            LeaseClaim {
                owner_id,
                now_ms,
                lease_expires_at_ms: now_ms + LEASE_MS,
                limit: 1,
            },
            "local",
        )
    };
    let now = SystemClock::now_ms();
    let pending_starts = claim("owner-a", now).await?;
    let [original] = pending_starts.as_slice() else {
        return Err("owner A should claim the one ready pending start".into());
    };
    assert_eq!(original.id, ID);
    assert_eq!(original.attempts, 1);
    let (first_owner, initial_expiry) = stored_pending_lease(&pool, ID).await?;
    assert_eq!(original.lease_owner.as_deref(), Some(first_owner.as_str()));
    assert!(first_owner.starts_with("owner-a:"));
    assert_eq!(initial_expiry, now + LEASE_MS);

    let dispatcher = Dispatcher::new("owner-a", pool.clone());
    let ledger = dispatcher.ledger();
    let slots = SlotsInUse {
        run: 1,
        ..SlotsInUse::default()
    };
    ledger.add_claims(slots);
    let handler = BlockingHandler::default();
    let mut in_flight = JoinSet::new();
    spawn_settlements(
        &mut in_flight,
        CycleClaims {
            pending_starts,
            slots,
            ..CycleClaims::default()
        },
        &dispatcher,
        ledger,
        &Arc::new(Notify::new()),
        &Effects,
        &handler,
    );
    timeout(Duration::from_secs(2), handler.started.notified()).await?;
    timeout(Duration::from_millis(LEASE_MS.unsigned_abs()) * 2 / 3, async {
        while stored_pending_lease(&pool, ID).await?.1 <= initial_expiry {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await
    .map_err(|_| "pending handler never extended the persisted lease expiry")??;

    assert!(
        claim("owner-b", initial_expiry).await?.is_empty(),
        "another worker must not reclaim at the original expiry"
    );
    assert!(!handler.dropped.load(Ordering::SeqCst));
    in_flight.shutdown().await;

    let (owner, renewed_expiry) = stored_pending_lease(&pool, ID).await?;
    assert_eq!(owner, first_owner);
    assert!(renewed_expiry > initial_expiry);
    assert!(
        claim("owner-b", renewed_expiry - 1).await?.is_empty(),
        "the row must remain unavailable right up to the renewed expiry"
    );
    let reclaimed = claim("owner-b", renewed_expiry).await?;
    let [row] = reclaimed.as_slice() else {
        return Err("owner B should reclaim the pending start at its renewed expiry".into());
    };
    assert_eq!(row.id, ID);
    assert_eq!(row.attempts, 1);
    assert!(
        row.lease_owner
            .as_deref()
            .is_some_and(|owner| owner.starts_with("owner-b:"))
    );
    pool.close().await;
    Ok(())
}

async fn pending_start_fixture(url: &str, id: &str) -> Result<PgPool, sqlx::Error> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET search_path TO pg_temp")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(url)
        .await?;
    sqlx::query(
        "CREATE TEMP TABLE factory_pending_starts (
            id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
            binding_id text NOT NULL, kickoff_key text NOT NULL, message text,
            status text NOT NULL, attempts integer NOT NULL,
            available_at timestamptz NOT NULL, lease_owner text, lease_expires_at timestamptz,
            created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
        )",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message,
            status, attempts, available_at, created_at, updated_at
        ) VALUES ($1::uuid, 'local', 'project-1', 'binding-1', 'kickoff-1', 'start',
                  'pending', 0, to_timestamp(0), now(), now())",
    )
    .bind(id)
    .execute(&pool)
    .await?;
    Ok(pool)
}

async fn stored_pending_lease(pool: &PgPool, id: &str) -> Result<(String, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT lease_owner, (extract(epoch FROM lease_expires_at) * 1000)::bigint
         FROM factory_pending_starts WHERE id = $1::uuid AND status = 'leased'",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn expired_claim_cancels_the_handler_even_when_renewal_stalls() {
    let handler = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        42
    };
    let outcome = while_pending(
        handler,
        Duration::from_millis(1),
        Instant::now() + Duration::from_millis(15),
        std::future::pending::<Option<Instant>>,
    )
    .await;
    assert_eq!(outcome, None);
}

#[tokio::test]
async fn failed_renewal_stops_the_handler_before_expiry() {
    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        while_pending(
            std::future::pending::<()>(),
            Duration::from_millis(1),
            Instant::now() + Duration::from_secs(10),
            || async { None },
        ),
    )
    .await;
    assert!(matches!(outcome, Ok(None)));
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn handler_completes_while_heartbeat_waits_on_its_pending_row()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = PgPool::connect(&url).await?;
    let mut setup = pool.acquire().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *setup)
        .await?;
    let table = format!("kickoff_heartbeat_{pid}");
    sqlx::query(&format!(
        "CREATE TABLE {table} (id int PRIMARY KEY, settled bool NOT NULL)"
    ))
    .execute(&mut *setup)
    .await?;
    let check = exercise_row_lock(&pool, &table).await;
    let cleanup = sqlx::query(&format!("DROP TABLE {table}"))
        .execute(&mut *setup)
        .await;
    check?;
    cleanup?;
    Ok(())
}

async fn exercise_row_lock(
    pool: &PgPool,
    table: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    sqlx::query(&format!("INSERT INTO {table} VALUES (1, false)"))
        .execute(pool)
        .await?;
    let mut tx = pool.begin().await?;
    let lock = format!("SELECT pg_backend_pid() FROM {table} WHERE id=1 FOR UPDATE");
    let pid: i32 = sqlx::query_scalar(&lock).fetch_one(&mut *tx).await?;
    let finish = async {
        for _ in 0..150 {
            let renewal_is_waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(pool)
            .await?;
            if renewal_is_waiting {
                sqlx::query(&format!("UPDATE {table} SET settled = true WHERE id=1"))
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(false)
    };
    let renew = || async {
        sqlx::query(&format!("UPDATE {table} SET settled = settled WHERE id=1"))
            .execute(pool)
            .await
            .ok()?;
        Some(Instant::now() + Duration::from_secs(4))
    };
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        while_pending(
            finish,
            Duration::from_millis(10),
            Instant::now() + Duration::from_secs(3),
            renew,
        ),
    )
    .await?
    .transpose()?;
    assert_eq!(result, Some(true));
    let settled: bool = sqlx::query_scalar(&format!("SELECT settled FROM {table} WHERE id=1"))
        .fetch_one(pool)
        .await?;
    assert!(settled);
    Ok(())
}
