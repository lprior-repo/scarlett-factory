use std::future::{Future, pending};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crate::feed::broker::{Broker, BrokerError, Subscription};
use crate::feed::dispatch_wake::publish_dispatch_wake;
use crate::feed::event::Event;
use crate::feed::memory_broker::MemoryBroker;
use crate::pg::factory_dispatch_cycle::CycleClaims;
use crate::pg::factory_dispatch_leases::{
    DeferredDecisionRow, LeaseClaim, PendingStartRow, claim_pending_starts_for_org,
};
use crate::pg::factory_dispatch_settle::{Admission, DecisionEffects};
use crate::run_start::pending_start::PendingStart;
use scarlett_core::contracts::factory_dispatch_cycle::{MaintenanceLane, Slot};
use scarlett_core::contracts::factory_dispatch_policy::{
    DispatchLimits, IDLE_RECHECK_MS, POLL_MS, SlotsInUse,
};
use scarlett_core::contracts::factory_dispatch_settle::AttemptError;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use super::{
    LEASE_MS, PendingHandler, PendingStartDisposition, Renewal, spawn_settlements, while_pending,
};
use crate::dispatcher::dispatcher::Dispatcher;
use crate::dispatcher::effects::SystemClock;
use crate::dispatcher::slots::SlotsLedger;

#[derive(Clone, Default)]
struct BlockingHandler {
    started: Arc<Notify>,
    dropped: Arc<AtomicBool>,
    lease_owner: Arc<Mutex<Option<String>>>,
}

impl PendingHandler for BlockingHandler {
    fn run(
        &self,
        _record: PendingStart,
        owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, crate::run_start::StartError>> + Send
    {
        let started = self.started.clone();
        let dropped = self.dropped.clone();
        let lease_owner = self.lease_owner.clone();
        let owner = owner.to_owned();
        async move {
            struct MarkDropped(Arc<AtomicBool>);
            impl Drop for MarkDropped {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            let _mark_dropped = MarkDropped(dropped);
            *lease_owner.lock().expect("lease owner mutex poisoned") = Some(owner);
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
                claim_generation: 1,
                available_at_ms: now,
                lease_owner: Some("owner-a:1:1:00000000-0000-4000-8000-000000000001".to_owned()),
                lease_expires_at_ms: Some(now + super::LEASE_MS),
                failure_code: None,
                last_error: None,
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
    let mut maintenance = super::maintenance::MaintenanceTasks::new();
    super::drain_all_in_flight(
        &mut in_flight,
        &mut maintenance,
        Duration::from_millis(20),
        &mut report,
    )
    .await;

    assert!(report.shutdown_timed_out);
    assert_eq!(report.unresolved, 1);
    assert!(handler.dropped.load(Ordering::SeqCst));
    assert_eq!(ledger.snapshot(), SlotsInUse::default());
}

#[derive(Clone)]
struct FailingHandler;

#[derive(Clone, Default)]
struct DroppingBroker {
    inner: MemoryBroker,
    drop_all: Arc<AtomicBool>,
    dropped: Arc<AtomicUsize>,
    forwarded: Arc<AtomicUsize>,
}

impl Broker for DroppingBroker {
    fn publish(&self, topic: &str, event: Event) -> Result<(), BrokerError> {
        if self.drop_all.load(Ordering::SeqCst) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        self.inner.publish(topic, event)?;
        self.forwarded.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn subscribe(&self, topic: &str) -> Result<Subscription, BrokerError> {
        self.inner.subscribe(topic)
    }
}

#[derive(Clone)]
struct PollProgressHandler {
    blocked_id: String,
    blocked_started: Arc<Notify>,
    blocked_dropped: Arc<AtomicBool>,
    completion_delay: Duration,
    changed: Arc<AtomicUsize>,
}

impl PendingHandler for PollProgressHandler {
    fn run(
        &self,
        record: PendingStart,
        _owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, crate::run_start::StartError>> + Send
    {
        let blocked_id = self.blocked_id.clone();
        let blocked_started = self.blocked_started.clone();
        let blocked_dropped = self.blocked_dropped.clone();
        let completion_delay = self.completion_delay;
        async move {
            if record.id == blocked_id {
                struct MarkDropped(Arc<AtomicBool>);
                impl Drop for MarkDropped {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _mark_dropped = MarkDropped(blocked_dropped);
                blocked_started.notify_one();
                pending().await
            } else {
                tokio::time::sleep(completion_delay).await;
                Ok(PendingStartDisposition::Complete)
            }
        }
    }

    fn changed(&self, _project: &str) {
        self.changed.fetch_add(1, Ordering::SeqCst);
    }
}

impl PendingHandler for FailingHandler {
    fn run(
        &self,
        _record: PendingStart,
        _owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, crate::run_start::StartError>> + Send
    {
        std::future::ready(Err(crate::run_start::StartError::Stopped))
    }
}

#[tokio::test]
async fn stopped_handler_releases_its_owned_slot() {
    let now = SystemClock::now_ms();
    let ledger = SlotsLedger::new();
    let slots = SlotsInUse {
        run: 1,
        ..SlotsInUse::default()
    };
    ledger.add_claims(slots);
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/dispatcher_unit")
        .expect("lazy PostgreSQL pool is valid");
    let dispatcher =
        Dispatcher::with_ledger("worker:pool", pool, DispatchLimits::DEFAULT, ledger.clone());
    let mut in_flight = JoinSet::new();
    spawn_settlements(
        &mut in_flight,
        CycleClaims {
            pending_starts: vec![PendingStartRow {
                id: "start-error".to_owned(),
                org_id: "org-1".to_owned(),
                factory_project_id: "project-1".to_owned(),
                binding_id: "binding-1".to_owned(),
                kickoff_key: "kickoff-error".to_owned(),
                message: Some("start".to_owned()),
                status: "leased".to_owned(),
                attempts: 1,
                claim_generation: 1,
                available_at_ms: now,
                lease_owner: Some(
                    "worker:pool:1:1:00000000-0000-4000-8000-000000000001".to_owned(),
                ),
                lease_expires_at_ms: Some(now + super::LEASE_MS),
                failure_code: None,
                last_error: None,
                created_at_ms: now,
                updated_at_ms: now,
            }],
            slots,
            ..CycleClaims::default()
        },
        &dispatcher,
        &ledger,
        &Arc::new(Notify::new()),
        &Effects,
        &FailingHandler,
    );

    let outcome = tokio::time::timeout(Duration::from_secs(1), in_flight.join_next())
        .await
        .expect("failed handler task completed")
        .expect("failed handler task was spawned");
    assert!(matches!(outcome, Ok(false)));
    assert_eq!(ledger.snapshot(), SlotsInUse::default());
}

#[tokio::test]
async fn settlement_panic_releases_its_owned_slot() {
    let ledger = SlotsLedger::new();
    ledger.add_claims(SlotsInUse {
        run: 1,
        ..SlotsInUse::default()
    });
    let mut in_flight = JoinSet::new();
    super::spawn_guarded(
        &mut in_flight,
        &ledger,
        Slot::Run,
        &Arc::new(Notify::new()),
        async { panic!("settlement failed") },
    );

    let outcome = tokio::time::timeout(Duration::from_secs(1), in_flight.join_next())
        .await
        .expect("failed settlement task completed")
        .expect("failed settlement task was spawned");
    assert!(outcome.is_err());
    assert_eq!(ledger.snapshot(), SlotsInUse::default());
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn pending_queue_heartbeat_extends_stored_expiry_and_blocks_reclaim_until_expiry()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const ID: &str = "00000000-0000-4000-8000-000000000001";
    const WORKER: &str = "owner-a:pool";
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
    let pending_starts = claim(WORKER, now).await?;
    let [original] = pending_starts.as_slice() else {
        return Err("the worker should claim the one ready pending start".into());
    };
    assert_eq!(original.id, ID);
    assert_eq!(original.attempts, 1);
    let original_claim_generation = original.claim_generation;
    assert_eq!(original_claim_generation, 1);
    let (first_owner, initial_expiry, stored_generation) = stored_pending_lease(&pool, ID).await?;
    assert_eq!(original.lease_owner.as_deref(), Some(first_owner.as_str()));
    assert!(first_owner.starts_with("owner-a:pool:"));
    assert_eq!(
        embedded_claim_generation(&first_owner),
        Some(original.claim_generation)
    );
    assert_eq!(u64::try_from(stored_generation)?, original.claim_generation);
    let database_now_ms = sqlx::query_scalar::<_, i64>(
        "SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint",
    )
    .fetch_one(&pool)
    .await?;
    assert!(initial_expiry >= database_now_ms);
    assert!(initial_expiry <= database_now_ms + LEASE_MS);

    let dispatcher = Dispatcher::new(WORKER, pool.clone());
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
    timeout(
        Duration::from_millis(LEASE_MS.unsigned_abs()) * 2 / 3,
        async {
            while stored_pending_lease(&pool, ID).await?.1 <= initial_expiry {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok::<_, sqlx::Error>(())
        },
    )
    .await
    .map_err(|_| "pending handler never extended the persisted lease expiry")??;

    let database_now_ms = sqlx::query_scalar::<_, i64>(
        "SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint",
    )
    .fetch_one(&pool)
    .await?;
    if database_now_ms >= initial_expiry {
        return Err("the pending lease expired before its heartbeat renewal".into());
    }
    assert!(
        claim("owner-b", database_now_ms).await?.is_empty(),
        "another worker must not reclaim while the database-clock lease is live"
    );
    assert!(!handler.dropped.load(Ordering::SeqCst));
    assert_eq!(
        handler
            .lease_owner
            .lock()
            .expect("lease owner mutex poisoned")
            .as_deref(),
        Some(first_owner.as_str())
    );
    in_flight.shutdown().await;

    let (owner, renewed_expiry, renewed_generation) = stored_pending_lease(&pool, ID).await?;
    assert_eq!(owner, first_owner);
    assert_eq!(renewed_generation, stored_generation);
    assert!(renewed_expiry > initial_expiry);
    let database_now_ms = sqlx::query_scalar::<_, i64>(
        "SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint",
    )
    .fetch_one(&pool)
    .await?;
    if database_now_ms >= renewed_expiry {
        return Err("the renewed pending lease expired before reclaim verification".into());
    }
    assert!(
        claim("owner-b", database_now_ms).await?.is_empty(),
        "another worker must not reclaim while the renewed database-clock lease is live"
    );
    timeout(Duration::from_millis(LEASE_MS.unsigned_abs() * 2), async {
        loop {
            let expired = sqlx::query_scalar::<_, bool>(
                "SELECT lease_expires_at <= clock_timestamp()
                 FROM factory_pending_starts WHERE id = $1::uuid",
            )
            .bind(ID)
            .fetch_one(&pool)
            .await?;
            if expired {
                break Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await??;
    let database_now_ms = sqlx::query_scalar::<_, i64>(
        "SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint",
    )
    .fetch_one(&pool)
    .await?;
    let reclaimed = claim(WORKER, database_now_ms + 2).await?;
    let [row] = reclaimed.as_slice() else {
        return Err(
            "the same logical owner should reclaim the pending start at its renewed expiry".into(),
        );
    };
    assert_eq!(row.id, ID);
    assert_eq!(row.attempts, 2);
    assert_eq!(row.claim_generation, 2);
    assert_eq!(
        u64::try_from(renewed_generation)?,
        original_claim_generation
    );
    let recovered_owner = row
        .lease_owner
        .as_deref()
        .ok_or("reclaimed row had no lease owner")?;
    assert!(recovered_owner.starts_with("owner-a:pool:"));
    assert_ne!(recovered_owner, first_owner);
    assert_eq!(
        embedded_claim_generation(recovered_owner),
        Some(row.claim_generation)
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
            status text NOT NULL, attempts integer NOT NULL, claim_generation bigint NOT NULL DEFAULT 0,
            available_at timestamptz NOT NULL, lease_owner text, lease_expires_at timestamptz,
            failure_code text, last_error text,
            created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
        )",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TEMP TABLE factory_deferred_decisions (
            id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
            evaluation_id text NOT NULL, work_item_id text, source_key text,
            idempotency_key text NOT NULL, causal_chain jsonb NOT NULL, actor jsonb,
            decision jsonb NOT NULL, status text NOT NULL, attempts integer NOT NULL,
            claim_generation bigint NOT NULL DEFAULT 0, delivery_generation integer NOT NULL DEFAULT 0,
            failure_occurrence integer NOT NULL DEFAULT 0, available_at timestamptz NOT NULL,
            lease_owner text, lease_expires_at timestamptz, last_error text, failure_code text,
            approved_at timestamptz, approved_by text, completed_at timestamptz,
            created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL
        )",
    )
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        "CREATE TEMP TABLE factory_run_bindings (
            id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
            work_item_id text NOT NULL
        );
        CREATE TEMP TABLE factory_board_items (
            id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL,
            metadata jsonb
        );",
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

async fn insert_pending_start(pool: &PgPool, id: &str, message: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message,
            status, attempts, available_at, created_at, updated_at
        ) VALUES ($1::uuid, 'local', 'project-1', 'binding-1', $2, $3,
                  'pending', 0, to_timestamp(0), now(), now())",
    )
    .bind(id)
    .bind(format!("kickoff-{id}"))
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_pending_starts(pool: &PgPool, ids: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message,
            status, attempts, available_at, created_at, updated_at
        )
        SELECT id::uuid, 'local', 'project-1', 'binding-1', 'kickoff-' || id, 'complete',
               'pending', 0, to_timestamp(0), now(), now()
        FROM unnest($1::text[]) AS ready(id)",
    )
    .bind(ids)
    .execute(pool)
    .await?;
    Ok(())
}

async fn pending_start_status(pool: &PgPool, id: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
}

async fn stored_pending_lease(pool: &PgPool, id: &str) -> Result<(String, i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT lease_owner, (extract(epoch FROM lease_expires_at) * 1000)::bigint, claim_generation
         FROM factory_pending_starts WHERE id = $1::uuid AND status = 'leased'",
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

async fn sent_pending_start_count(pool: &PgPool, ids: &[String]) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM factory_pending_starts
         WHERE id::text = ANY($1::text[]) AND status = 'sent'",
    )
    .bind(ids)
    .fetch_one(pool)
    .await
}

fn embedded_claim_generation(lease_owner: &str) -> Option<u64> {
    let mut parts = lease_owner.rsplit(':');
    parts.next()?;
    parts.next()?.parse().ok()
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
        || pending::<Renewal>(),
    )
    .await;
    assert_eq!(outcome, None);
}

#[tokio::test(start_paused = true)]
async fn transient_renewal_failures_do_not_cancel_a_completing_handler() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let outcome = while_pending(
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            7
        },
        Duration::from_millis(10),
        Instant::now() + Duration::from_millis(200),
        || async {
            if counter.fetch_add(1, Ordering::SeqCst) < 2 {
                Renewal::Transient
            } else {
                Renewal::Extended(Instant::now() + Duration::from_secs(30))
            }
        },
    )
    .await;
    assert_eq!(outcome, Some(7));
}

#[tokio::test(start_paused = true)]
async fn completing_handler_wins_a_dead_heat_with_lease_expiry() {
    let outcome = while_pending(
        async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            42
        },
        Duration::from_millis(50),
        Instant::now() + Duration::from_millis(100),
        || pending::<Renewal>(),
    )
    .await;
    assert_eq!(outcome, Some(42));
}

#[tokio::test]
async fn failed_renewal_stops_the_handler_before_expiry() {
    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        while_pending(
            std::future::pending::<()>(),
            Duration::from_millis(1),
            Instant::now() + Duration::from_secs(10),
            || async { Renewal::Lost },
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
        "CREATE TABLE {table} (
            id int PRIMARY KEY, settled bool NOT NULL,
            claim_generation bigint NOT NULL, lease_owner text NOT NULL
        )"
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
    const LEASE_OWNER: &str = "worker:pool:1:1:00000000-0000-4000-8000-000000000001";
    const CLAIM_GENERATION: i64 = 1;
    sqlx::query(&format!(
        "INSERT INTO {table} (id, settled, claim_generation, lease_owner)
         VALUES (1, false, $1, $2)"
    ))
    .bind(CLAIM_GENERATION)
    .bind(LEASE_OWNER)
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
        match sqlx::query(&format!(
            "UPDATE {table} SET settled = settled
             WHERE id=1 AND lease_owner=$1 AND claim_generation=$2"
        ))
        .bind(LEASE_OWNER)
        .bind(CLAIM_GENERATION)
        .execute(pool)
        .await
        {
            Ok(_) => Renewal::Extended(Instant::now() + Duration::from_secs(4)),
            Err(_) => Renewal::Transient,
        }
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

#[derive(Clone)]
struct NeverMaintenance;

impl super::MaintenanceHandler for NeverMaintenance {
    fn enabled(&self, _lane: MaintenanceLane) -> bool {
        false
    }

    fn step(&self, _lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
        std::future::ready(Ok(0))
    }
}

struct FailedSubscriptionBroker;

impl Broker for FailedSubscriptionBroker {
    fn publish(&self, _topic: &str, _event: Event) -> Result<(), BrokerError> {
        Ok(())
    }

    fn subscribe(&self, _topic: &str) -> Result<Subscription, BrokerError> {
        Err(BrokerError::Unavailable("subscription disabled".to_owned()))
    }
}

#[test]
fn failed_wake_subscription_warns_and_caps_degraded_idle_to_poll_interval() {
    let (subscription, warning) =
        super::open_wake_subscription(&FailedSubscriptionBroker, "replica-a");
    assert!(subscription.is_none());
    let warning = warning.expect("failed subscription must produce a warning");
    assert!(warning.starts_with(super::WAKE_SUBSCRIPTION_WARNING));
    assert!(warning.contains("subscription disabled"));

    let healthy_broker = MemoryBroker::new();
    let (healthy_subscription, healthy_warning) =
        super::open_wake_subscription(&healthy_broker, "replica-a");
    assert!(healthy_subscription.is_some());
    assert!(healthy_warning.is_none());
    assert!(super::may_sleep_past_poll(false, false, false, false, true));

    let may_sleep_past_poll =
        super::may_sleep_past_poll(false, false, false, false, subscription.is_some());
    let idle_delay = if may_sleep_past_poll {
        Some(Ok(IDLE_RECHECK_MS))
    } else {
        None
    };
    let (delay_ms, error) = super::retry::schedule_delay_ms(idle_delay);
    assert_eq!(delay_ms, POLL_MS);
    assert!(error.is_none());
}

#[derive(Clone)]
struct ProgressMaintenance {
    completed: Arc<AtomicUsize>,
}

impl super::MaintenanceHandler for ProgressMaintenance {
    fn enabled(&self, lane: MaintenanceLane) -> bool {
        lane == MaintenanceLane::RouteAgain
    }

    fn step(&self, _lane: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
        let completed = self.completed.clone();
        async move {
            completed.fetch_add(1, Ordering::Release);
            Ok(1)
        }
    }
}

#[tokio::test]
async fn maintenance_progress_reaps_completed_settlements_before_continuing() {
    const CYCLES: usize = 100;
    let settlements_completed = Arc::new(AtomicUsize::new(0));
    let maintenance_completed = Arc::new(AtomicUsize::new(0));
    let maintenance_handler = ProgressMaintenance {
        completed: maintenance_completed.clone(),
    };
    let mut in_flight = JoinSet::new();
    let mut maintenance = super::maintenance::MaintenanceTasks::new();
    let pool =
        PgPool::connect_lazy("postgres://localhost/dispatcher_unit").expect("lazy pool is valid");
    let mut dispatcher = Dispatcher::new("owner-a", pool);
    dispatcher.start();
    let mut report = super::ServeReport::default();
    let now_ms = SystemClock::now_ms();

    for cycle in 1..=CYCLES {
        let settlements_completed_by_task = settlements_completed.clone();
        in_flight.spawn(async move {
            settlements_completed_by_task.fetch_add(1, Ordering::Release);
            true
        });
        maintenance.spawn_due(&maintenance_handler, now_ms);
        timeout(Duration::from_secs(1), async {
            while settlements_completed.load(Ordering::Acquire) < cycle
                || maintenance_completed.load(Ordering::Acquire) < cycle
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("settlement and maintenance tasks complete");

        let reaped = super::reap_finished(
            &mut in_flight,
            &mut maintenance,
            &mut report,
            &mut dispatcher,
            now_ms,
        );
        assert!(reaped.maintenance_progress);
        assert!(in_flight.is_empty());
        assert!(maintenance.is_empty());
        assert_eq!(
            report.settled,
            u64::try_from(cycle).expect("bounded cycle count")
        );
    }
    assert_eq!(report.unresolved, 0);
}

#[tokio::test]
async fn guarded_settlement_release_interrupts_backlog_pacing()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let ledger = SlotsLedger::new();
    ledger.add_claims(SlotsInUse {
        run: 1,
        interactive: 0,
        bookkeeping: 0,
    });
    let settlement_wake = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut in_flight = JoinSet::new();
    let task_started = Arc::clone(&started);
    let task_release = Arc::clone(&release);
    super::spawn_guarded(
        &mut in_flight,
        &ledger,
        Slot::Run,
        &settlement_wake,
        async move {
            task_started.notify_one();
            task_release.notified().await;
            true
        },
    );
    timeout(Duration::from_secs(1), started.notified()).await?;
    let (_shutdown_tx, mut shutdown) = watch::channel(false);
    let pace_wake = Arc::clone(&settlement_wake);
    let pacing =
        tokio::spawn(async move { super::pace_wake_backlog(&mut shutdown, &pace_wake).await });
    tokio::task::yield_now().await;
    release.notify_one();
    assert!(
        timeout(Duration::from_millis(100), pacing)
            .await?
            .is_ok_and(|resumed| resumed)
    );
    assert_eq!(ledger.snapshot(), SlotsInUse::default());
    assert!(in_flight.join_next().await.is_some());
    Ok(())
}

#[tokio::test]
async fn serve_loop_keeps_cycling_under_sustained_peer_wakes_with_a_failing_cycle() {
    let broker = MemoryBroker::new();
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let wake = Arc::new(Notify::new());
    let ledger = SlotsLedger::new();
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/dispatcher_unit")
        .expect("lazy pool is valid");
    let mut dispatcher = Dispatcher::with_ledger("owner-a", pool, DispatchLimits::DEFAULT, ledger);
    let effects = Effects;
    let handler = FailingHandler;
    let maintenance_handler = NeverMaintenance;
    let publisher = tokio::spawn({
        let broker = broker.clone();
        async move {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_secs(2)).await;
                publish_dispatch_wake(&broker, "replica-b").expect("peer wake publishes");
            }
        }
    });
    let shutdown_signal = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        shutdown_tx.send(true).expect("shutdown value sent");
    });
    let start = Instant::now();
    let report = timeout(
        Duration::from_secs(30),
        super::serve_with_drain_budget(
            super::Serve {
                dispatcher: &mut dispatcher,
                broker: &broker,
                origin: "replica-a",
                wake,
                shutdown: &mut shutdown_rx,
                decision_effects: &effects,
                pending_handler: &handler,
                maintenance: maintenance_handler,
            },
            Duration::from_secs(3),
        ),
    )
    .await
    .expect("serve loop exits after shutdown");
    publisher.await.expect("publisher task completes");
    shutdown_signal.await.expect("shutdown signal completes");
    assert_eq!(report.settled, 0);
    assert!(!report.shutdown_timed_out);
    assert!(
        start.elapsed() <= Duration::from_secs(8),
        "the loop must exit promptly after shutdown under sustained wake pressure"
    );
}

fn spawn_progress_dispatcher(
    pool: PgPool,
    broker: impl Broker + 'static,
    handler: PollProgressHandler,
    mut shutdown: watch::Receiver<bool>,
    drain_budget: Duration,
) -> JoinSet<super::ServeReport> {
    let mut task = JoinSet::new();
    task.spawn(async move {
        let mut dispatcher = Dispatcher::new("owner-a:pool", pool);
        super::serve_with_drain_budget(
            super::Serve {
                dispatcher: &mut dispatcher,
                broker: &broker,
                origin: "replica-a",
                wake: Arc::new(Notify::new()),
                shutdown: &mut shutdown,
                decision_effects: &Effects,
                pending_handler: &handler,
                maintenance: NeverMaintenance,
            },
            drain_budget,
        )
        .await
    });
    task
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn ready_batch_does_not_starve_pending_lease_renewal()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const BLOCKED_ID: &str = "00000000-0000-4000-8000-000000000021";
    const READY_COUNT: usize = 110;
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = pending_start_fixture(&url, BLOCKED_ID).await?;
    let ready_ids = (0..READY_COUNT)
        .map(|index| format!("00000000-0000-4000-8000-{:012x}", index + 0x100))
        .collect::<Vec<_>>();
    insert_pending_starts(&pool, &ready_ids).await?;

    let handler = PollProgressHandler {
        blocked_id: BLOCKED_ID.to_owned(),
        blocked_started: Arc::new(Notify::new()),
        blocked_dropped: Arc::new(AtomicBool::new(false)),
        completion_delay: Duration::from_secs(1),
        changed: Arc::new(AtomicUsize::new(0)),
    };
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut serve = spawn_progress_dispatcher(
        pool.clone(),
        MemoryBroker::new(),
        handler.clone(),
        shutdown_rx,
        Duration::from_millis(100),
    );

    timeout(Duration::from_secs(5), async {
        tokio::select! {
            report = serve.join_next() => panic!("serve exited before handling work: {report:?}"),
            _ = handler.blocked_started.notified() => {}
        }
    })
    .await?;
    let (original_owner, original_expiry, generation) =
        stored_pending_lease(&pool, BLOCKED_ID).await?;
    assert_eq!(generation, 1);

    assert!(
        !handler.blocked_dropped.load(Ordering::SeqCst),
        "the leased handler must remain owned while the ready backlog is processed"
    );
    let sent_at_renewal = timeout(Duration::from_millis(LEASE_MS as u64), async {
        loop {
            tokio::select! {
                report = serve.join_next() => {
                    return Err(
                        format!("serve exited before the blocked lease renewed: {report:?}")
                            .into(),
                    );
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            let (owner, expiry, renewed_generation) =
                stored_pending_lease(&pool, BLOCKED_ID).await?;
            if owner != original_owner || renewed_generation != generation {
                return Err("the blocked task's lease was reclaimed instead of renewed".into());
            }
            let sent = sent_pending_start_count(&pool, &ready_ids).await?;
            if usize::try_from(sent)? == READY_COUNT {
                return Err("the ready batch drained before the blocked lease renewed".into());
            }
            if expiry > original_expiry {
                break Ok::<i64, Box<dyn std::error::Error + Send + Sync>>(sent);
            }
        }
    })
    .await??;
    assert!(sent_at_renewal < i64::try_from(READY_COUNT)?);

    let progress = timeout(Duration::from_millis(LEASE_MS.unsigned_abs() * 2), async {
        loop {
            tokio::select! {
                report = serve.join_next() => {
                    return Err(
                        format!("serve exited before the ready batch completed: {report:?}")
                            .into(),
                    );
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            let (owner, expiry, renewed_generation) =
                stored_pending_lease(&pool, BLOCKED_ID).await?;
            if owner != original_owner || renewed_generation != generation {
                return Err("the blocked task's lease was reclaimed instead of renewed".into());
            }
            let sent = sent_pending_start_count(&pool, &ready_ids).await?;
            if usize::try_from(sent)? == READY_COUNT && expiry > original_expiry {
                break Ok::<i64, Box<dyn std::error::Error + Send + Sync>>(sent);
            }
        }
    })
    .await??;

    shutdown_tx.send(true)?;
    let report = timeout(Duration::from_secs(2), serve.join_next())
        .await?
        .ok_or("dispatcher task missing")??;
    assert_eq!(progress, i64::try_from(READY_COUNT)?);
    assert_eq!(report.settled, u64::try_from(READY_COUNT)?);
    assert!(handler.blocked_dropped.load(Ordering::SeqCst));
    assert_eq!(
        sent_pending_start_count(&pool, &ready_ids).await?,
        i64::try_from(READY_COUNT)?
    );
    assert!(stored_pending_lease(&pool, BLOCKED_ID).await?.1 > original_expiry);
    pool.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn dropped_peer_wake_does_not_starve_ready_work_or_lease_renewal()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const BLOCKED_ID: &str = "00000000-0000-4000-8000-000000000011";
    const READY_ID: &str = "00000000-0000-4000-8000-000000000012";
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = pending_start_fixture(&url, BLOCKED_ID).await?;
    let broker = DroppingBroker::default();
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let handler = PollProgressHandler {
        blocked_id: BLOCKED_ID.to_owned(),
        blocked_started: Arc::new(Notify::new()),
        blocked_dropped: Arc::new(AtomicBool::new(false)),
        completion_delay: Duration::ZERO,
        changed: Arc::new(AtomicUsize::new(0)),
    };
    let mut dispatcher = Dispatcher::new("owner-a:pool", pool.clone());
    let effects = Effects;
    let maintenance = NeverMaintenance;
    let publisher_shutdown = shutdown_rx.clone();
    let mut serve = Box::pin(super::serve_with_drain_budget(
        super::Serve {
            dispatcher: &mut dispatcher,
            broker: &broker,
            origin: "replica-a",
            wake: Arc::new(Notify::new()),
            shutdown: &mut shutdown_rx,
            decision_effects: &effects,
            pending_handler: &handler,
            maintenance,
        },
        Duration::from_millis(250),
    ));
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            report = &mut serve => panic!("serve exited before handling work: {report:?}"),
            _ = handler.blocked_started.notified() => {}
        }
    })
    .await?;

    let (original_owner, original_expiry, original_generation) =
        stored_pending_lease(&pool, BLOCKED_ID).await?;
    insert_pending_start(&pool, READY_ID, "complete").await?;
    // The ready row's wake and all subsequent peer wakes are lost while another
    // handler remains leased, so only the poll interval can find the ready row.
    broker.drop_all.store(true, Ordering::SeqCst);
    publish_dispatch_wake(&broker, "replica-b").expect("test broker drops the wake");
    assert_eq!(broker.dropped.load(Ordering::SeqCst), 1);

    let peer_wakes_started = Arc::new(Notify::new());
    let dropped_peer_wakes = broker.dropped.clone();
    let publisher = tokio::spawn({
        let broker = broker.clone();
        let mut publisher_shutdown = publisher_shutdown;
        let peer_wakes_started = peer_wakes_started.clone();
        async move {
            loop {
                tokio::select! {
                    _ = publisher_shutdown.changed() => break,
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {
                        publish_dispatch_wake(&broker, "replica-b").expect("test broker accepts dropped wake");
                        if dropped_peer_wakes.load(Ordering::SeqCst) == 5 {
                            peer_wakes_started.notify_one();
                        }
                    }
                }
            }
        }
    });
    let progress_result: Result<_, Box<dyn std::error::Error + Send + Sync>> = async {
        timeout(Duration::from_secs(2), peer_wakes_started.notified()).await?;
        let progress = async {
            loop {
                let observations: Result<_, Box<dyn std::error::Error + Send + Sync>> =
                    tokio::select! {
                        report = &mut serve => {
                            Err(format!("serve exited before progress: {report:?}").into())
                        }
                        result = async {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            let ready_status = pending_start_status(&pool, READY_ID).await?;
                            let lease = stored_pending_lease(&pool, BLOCKED_ID).await?;
                            Ok::<_, sqlx::Error>((ready_status, lease))
                        } => result.map_err(Into::into),
                    };
                let (ready_status, (owner, renewed_expiry, generation)) = match observations {
                    Ok(observations) => observations,
                    Err(error) => break Err(error),
                };
                if ready_status == "sent"
                    && owner == original_owner
                    && generation == original_generation
                    && renewed_expiry > original_expiry
                {
                    break Ok(());
                }
            }
        };
        timeout(Duration::from_millis((LEASE_MS - 2_000) as u64), progress).await??;
        Ok((
            broker.dropped.load(Ordering::SeqCst),
            broker.forwarded.load(Ordering::SeqCst),
            handler.changed.load(Ordering::SeqCst),
            handler.blocked_dropped.load(Ordering::SeqCst),
        ))
    }
    .await;

    shutdown_tx.send(true)?;
    publisher.await?;
    let report = timeout(Duration::from_secs(2), serve).await?;
    let (dropped_wakes, forwarded_wakes, changed, blocked_dropped) = progress_result?;
    assert!(dropped_wakes > 5);
    assert_eq!(forwarded_wakes, 0);
    assert_eq!(changed, 1);
    assert!(
        !blocked_dropped,
        "the still-owned blocked task must not be cancelled or reclaimed before renewal"
    );
    assert_eq!(report.settled, 1);
    assert!(handler.blocked_dropped.load(Ordering::SeqCst));
    assert_eq!(pending_start_status(&pool, READY_ID).await?, "sent");
    pool.close().await;
    Ok(())
}

async fn pending_status(pool: &PgPool, id: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
}

/// Holds claims while the pause file exists, keeps renewing the running claim,
/// and resumes within one poll after the file is removed.
async fn pause_script(
    pool: &PgPool,
    pause_path: &std::path::Path,
    first: &str,
    second: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let poll = Duration::from_millis(POLL_MS.unsigned_abs());
    // A start whose run already executed is claimed even while paused, which
    // also shows that the paused claim query itself succeeds.
    let executed = "00000000-0000-4000-8000-0000000000a3";
    insert_pending_start(pool, executed, "executed start").await?;
    sqlx::query(
        "CREATE TEMP TABLE factory_open_runs AS
         SELECT 'factory-kickoff:' || id::text || ':1' AS kickoff_id, org_id, factory_project_id,
                binding_id, NULL::text AS end_reason
         FROM factory_pending_starts WHERE id = $1::uuid",
    )
    .bind(executed)
    .execute(pool)
    .await?;
    timeout(poll * 5, async {
        while pending_status(pool, executed).await? != "leased" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await
    .map_err(|_| "a start with an executed run was not recovered while paused")??;
    tokio::time::sleep(poll * 3).await;
    if pending_status(pool, first).await? != "pending" {
        return Err("a claim ran while the pause file existed".into());
    }
    std::fs::remove_file(pause_path)?;
    timeout(poll * 5, async {
        while pending_status(pool, first).await? != "leased" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await
    .map_err(|_| "the pending start was not claimed within five polls of resuming")??;

    std::fs::write(pause_path, b"")?;
    insert_pending_start(pool, second, "second start").await?;
    let before = stored_pending_lease(pool, first).await?.1;
    timeout(Duration::from_millis(LEASE_MS.unsigned_abs()), async {
        while stored_pending_lease(pool, first).await?.1 <= before {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await
    .map_err(|_| "the running claim was not renewed while paused")??;
    if pending_status(pool, second).await? != "pending" {
        return Err("a new claim ran while the pause file was present again".into());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn pause_file_holds_new_claims_while_renewal_continues_and_resumes_within_a_poll()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const FIRST: &str = "00000000-0000-4000-8000-0000000000a1";
    const SECOND: &str = "00000000-0000-4000-8000-0000000000a2";
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = pending_start_fixture(&url, FIRST).await?;
    let dir = tempfile::tempdir()?;
    let pause_path = dir.path().join("pause");
    std::fs::write(&pause_path, b"")?;
    let mut dispatcher = Dispatcher::new("owner-pause:pool", pool.clone()).with_pause(
        crate::dispatcher::pause::DispatchPause::at(pause_path.clone()),
    );
    let handler = BlockingHandler::default();
    let broker = MemoryBroker::new();
    let effects = Effects;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let serve = super::serve_with_drain_budget(
        super::Serve {
            dispatcher: &mut dispatcher,
            broker: &broker,
            origin: "replica-a",
            wake: Arc::new(Notify::new()),
            shutdown: &mut shutdown_rx,
            decision_effects: &effects,
            pending_handler: &handler,
            maintenance: NeverMaintenance,
        },
        Duration::from_millis(200),
    );
    let script = async {
        let outcome = pause_script(&pool, &pause_path, FIRST, SECOND).await;
        shutdown_tx.send(true).ok();
        outcome
    };
    let (_report, outcome) = timeout(Duration::from_secs(90), async {
        tokio::join!(serve, script)
    })
    .await
    .map_err(|_| "the paused dispatch loop did not stop")?;
    outcome
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to disposable PostgreSQL"]
async fn dropped_wakes_during_sustained_arrivals_preserve_progress_and_renewal()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    const BLOCKED_ID: &str = "00000000-0000-4000-8000-000000000031";
    const WAVES: usize = 13;
    const PER_WAVE: usize = 8;
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = pending_start_fixture(&url, BLOCKED_ID).await?;
    let broker = DroppingBroker::default();
    broker.drop_all.store(true, Ordering::SeqCst);
    let handler = PollProgressHandler {
        blocked_id: BLOCKED_ID.to_owned(),
        blocked_started: Arc::new(Notify::new()),
        blocked_dropped: Arc::new(AtomicBool::new(false)),
        completion_delay: Duration::from_millis(100),
        changed: Arc::new(AtomicUsize::new(0)),
    };
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut serve = spawn_progress_dispatcher(
        pool.clone(),
        broker.clone(),
        handler.clone(),
        shutdown_rx,
        Duration::from_millis(250),
    );
    tokio::select! {
        result = serve.join_next() => return Err(format!("dispatcher stopped at startup: {result:?}").into()),
        result = timeout(Duration::from_secs(5), handler.blocked_started.notified()) => result?,
    }
    let (owner, original_expiry, generation) = stored_pending_lease(&pool, BLOCKED_ID).await?;
    let ids: Vec<_> = (0..WAVES * PER_WAVE)
        .map(|index| format!("00000000-0000-4000-8000-{:012x}", index + 0x200))
        .collect();
    let poll_interval = Duration::from_millis(u64::try_from(POLL_MS)?);
    let arrivals = async {
        let mut previous = 0;
        for (wave, batch) in ids.chunks_exact(PER_WAVE).enumerate() {
            insert_pending_starts(&pool, batch).await?;
            publish_dispatch_wake(&broker, "replica-b").map_err(|error| format!("{error:?}"))?;
            tokio::time::sleep(poll_interval).await;
            assert!(
                !handler.blocked_dropped.load(Ordering::SeqCst),
                "pending handler lost its lease during arrivals"
            );
            let completed = sent_pending_start_count(&pool, &ids).await?;
            assert!(completed >= previous);
            if wave >= 2 {
                assert!(completed >= i64::try_from((wave - 1) * PER_WAVE)?);
            }
            let (current_owner, _, current_generation) =
                stored_pending_lease(&pool, BLOCKED_ID).await?;
            assert_eq!(
                (current_owner.as_str(), current_generation),
                (owner.as_str(), generation)
            );
            previous = completed;
        }
        while sent_pending_start_count(&pool, &ids).await? != i64::try_from(ids.len())? {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (current_owner, renewed_expiry, current_generation) =
            stored_pending_lease(&pool, BLOCKED_ID).await?;
        assert_eq!((current_owner, current_generation), (owner, generation));
        assert!(renewed_expiry > original_expiry);
        assert!(!handler.blocked_dropped.load(Ordering::SeqCst));
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    };
    tokio::select! {
        result = serve.join_next() => return Err(format!("dispatcher stopped during arrivals: {result:?}").into()),
        result = timeout(poll_interval * (u32::try_from(WAVES)? + 5), arrivals) => result??,
    }
    shutdown_tx.send(true)?;
    let report = timeout(Duration::from_secs(2), serve.join_next())
        .await?
        .ok_or("dispatcher task missing")??;
    assert_eq!(report.settled, u64::try_from(ids.len())?);
    assert_eq!(handler.changed.load(Ordering::SeqCst), ids.len());
    assert_eq!(broker.dropped.load(Ordering::SeqCst), WAVES);
    assert_eq!(broker.forwarded.load(Ordering::SeqCst), 0);
    assert!(handler.blocked_dropped.load(Ordering::SeqCst));
    Ok(())
}
