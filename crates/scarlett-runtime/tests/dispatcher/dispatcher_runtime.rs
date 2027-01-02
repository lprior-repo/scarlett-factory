use scarlett_core::contracts::factory_dispatch_cycle::Slot;
use scarlett_core::contracts::factory_dispatch_policy::{LEASE_MS, SlotsInUse};
use scarlett_core::contracts::factory_dispatch_wake::WakeAction;
use scarlett_runtime::dispatcher::Dispatcher;
use scarlett_runtime::pg::factory_dispatch_cycle::CycleClaims;
use scarlett_runtime::pg::factory_dispatch_leases::{
    LeaseClaim, LeaseIdentity, claim_pending_starts, complete_deferred_decision,
    complete_pending_start,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::{error::Error, net::IpAddr};

type TestResult = Result<(), Box<dyn Error>>;

const T0: i64 = 1_800_000_000_000;
const LEASE: i64 = 30_000;
const ORG: &str = "org-1";
const PROJECT: &str = "proj-1";

const DDL: &str = "
CREATE TABLE factory_deferred_decisions (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    evaluation_id text NOT NULL,
    work_item_id text,
    source_key text,
    idempotency_key text NOT NULL,
    causal_chain jsonb NOT NULL,
    actor jsonb,
    decision jsonb NOT NULL,
    status text NOT NULL,
    attempts integer NOT NULL,
    claim_generation bigint DEFAULT 0 NOT NULL,
    delivery_generation integer DEFAULT 0 NOT NULL,
    failure_occurrence integer DEFAULT 0 NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    last_error text,
    failure_code text,
    approved_at timestamp with time zone,
    approved_by text,
    completed_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
CREATE TABLE factory_pending_starts (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    binding_id text NOT NULL,
    kickoff_key text NOT NULL,
    message text,
    status text NOT NULL,
    attempts integer NOT NULL,
    claim_generation bigint DEFAULT 0 NOT NULL,
    available_at timestamp with time zone NOT NULL,
    lease_owner text,
    lease_expires_at timestamp with time zone,
    failure_code text,
    last_error text,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);
";

fn disposable_test_url(opt_in: Option<&str>, url: Option<&str>) -> Result<String, Box<dyn Error>> {
    if opt_in != Some("yes") {
        return Err(
            "SCARLETT_TEST_DISPOSABLE_DB=yes is required to run dispatcher PostgreSQL tests".into(),
        );
    }
    let url =
        url.ok_or("SCARLETT_PG_TEST_URL must point to a disposable local PostgreSQL database")?;
    let options = url.parse::<sqlx::postgres::PgConnectOptions>()?;
    let host = options.get_host();
    let address = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if address != "localhost" && !address.parse::<IpAddr>()?.is_loopback() {
        return Err("dispatcher PostgreSQL tests require a loopback URL".into());
    }
    Ok(url.to_owned())
}

fn isolated_schema_name(label: &str) -> String {
    let label: String = label
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '_')
        .take(16)
        .collect();
    let label = if label.is_empty() { "test" } else { &label };
    format!("dispatcher_{label}_{}", uuid::Uuid::new_v4().simple())
}

struct SchemaCleanup {
    url: String,
    schema: String,
    pool: Option<PgPool>,
    armed: bool,
}

impl SchemaCleanup {
    fn new(url: &str, schema: &str) -> Self {
        Self {
            url: url.to_owned(),
            schema: schema.to_owned(),
            pool: None,
            armed: true,
        }
    }

    fn set_pool(&mut self, pool: PgPool) {
        self.pool = Some(pool);
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SchemaCleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let url = self.url.clone();
        let schema = self.schema.clone();
        let pool = self.pool.take();
        let worker = std::thread::Builder::new()
            .name("dispatcher-schema-cleanup".to_owned())
            .spawn(move || {
                drop(pool);
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => {
                        if let Err(error) = runtime.block_on(remove_schema(&url, &schema)) {
                            eprintln!("failed to clean up dispatcher schema: {error}");
                        }
                    }
                    Err(error) => {
                        eprintln!("failed to create dispatcher cleanup runtime: {error}")
                    }
                }
            });
        match worker {
            Ok(worker) => {
                if worker.join().is_err() {
                    eprintln!("dispatcher schema cleanup worker panicked");
                }
            }
            Err(error) => eprintln!("failed to start dispatcher schema cleanup: {error}"),
        }
    }
}

async fn remove_schema(url: &str, schema: &str) -> Result<(), sqlx::Error> {
    let admin = PgPool::connect(url).await?;
    let result = sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await
        .map(|_| ());
    admin.close().await;
    result
}

async fn fresh_pool(label: &str) -> Result<(PgPool, String, SchemaCleanup), Box<dyn Error>> {
    let opt_in = std::env::var("SCARLETT_TEST_DISPOSABLE_DB").ok();
    let url = std::env::var("SCARLETT_PG_TEST_URL").ok();
    let url = disposable_test_url(opt_in.as_deref(), url.as_deref())?;
    let schema = isolated_schema_name(label);
    let mut cleanup = SchemaCleanup::new(&url, &schema);
    let admin = PgPool::connect(&url).await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;

    let setup = async {
        let search_path = schema.clone();
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .after_connect(move |conn, _meta| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {search_path}"))
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            })
            .connect(&url)
            .await?;
        sqlx::raw_sql(DDL).execute(&pool).await?;
        sqlx::raw_sql(include_str!("../pg/support/dispatch_capacity_schema.sql")).execute(&pool).await?;
        sqlx::raw_sql(include_str!("../../../../migrations/0567-planning-deferrals.sql")).execute(&pool).await?;
        Ok::<_, sqlx::Error>(pool)
    }
    .await;

    match setup {
        Ok(pool) => {
            cleanup.set_pool(pool.clone());
            Ok((pool, schema, cleanup))
        }
        Err(setup_error) => match remove_schema(&url, &schema).await {
            Ok(()) => {
                cleanup.disarm();
                Err(setup_error.into())
            }
            Err(cleanup_error) => Err(format!(
                "{setup_error}; failed to clean up isolated schema: {cleanup_error}"
            )
            .into()),
        },
    }
}

async fn drop_schema(pool: PgPool, schema: &str, mut cleanup: SchemaCleanup) -> TestResult {
    pool.close().await;
    let opt_in = std::env::var("SCARLETT_TEST_DISPOSABLE_DB").ok();
    let url = std::env::var("SCARLETT_PG_TEST_URL").ok();
    let url = disposable_test_url(opt_in.as_deref(), url.as_deref())?;
    remove_schema(&url, schema).await?;
    cleanup.disarm();
    Ok(())
}

fn uuid(n: u64) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

struct Seed<'a> {
    n: u64,
    decision: Value,
    causal_chain: Value,
    actor: Option<Value>,
    status: &'a str,
    available_ms: i64,
}

async fn seed_decision(pool: &PgPool, seed: Seed<'_>) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_deferred_decisions (
            id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain, actor,
            decision, status, attempts, available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'eval-1', $4, $5, $6, $7, $8, 0,
                 to_timestamp($9::float8 / 1000::float8),
                 to_timestamp($10::float8 / 1000::float8),
                 to_timestamp($10::float8 / 1000::float8))",
    )
    .bind(uuid(seed.n))
    .bind(ORG)
    .bind(PROJECT)
    .bind(format!("key-{}", seed.n))
    .bind(seed.causal_chain)
    .bind(seed.actor)
    .bind(seed.decision)
    .bind(seed.status)
    .bind(seed.available_ms as f64)
    .bind((T0 + seed.n as i64) as f64)
    .execute(pool)
    .await?;
    Ok(())
}

fn automated_seed(n: u64) -> Seed<'static> {
    Seed {
        n,
        decision: json!({"type": "invokeSkill"}),
        causal_chain: json!(["x"]),
        actor: None,
        status: "pending",
        available_ms: T0,
    }
}

fn claimed_ids(claims: &CycleClaims) -> Vec<String> {
    claims
        .decisions
        .iter()
        .map(|claimed| claimed.row.id.clone())
        .collect()
}

fn identity<'a>(id: &'a str, owner: &'a str) -> LeaseIdentity<'a> {
    LeaseIdentity {
        id,
        org_id: ORG,
        factory_project_id: PROJECT,
        owner_id: owner,
    }
}

fn lazy_pool() -> Result<PgPool, Box<dyn Error>> {
    Ok(PgPoolOptions::new().connect_lazy("postgres://localhost/dispatcher_unit")?)
}
#[test]
fn dispatcher_postgres_requires_explicit_disposable_database_opt_in() {
    for opt_in in [None, Some("no"), Some("YES")] {
        assert!(
            disposable_test_url(opt_in, Some("postgres://127.0.0.1/db")).is_err(),
            "accepted opt-in value {opt_in:?}"
        );
    }
}

#[test]
fn dispatcher_postgres_rejects_non_loopback_urls_before_connecting() {
    for url in [
        "postgres://localhost.example/db",
        "postgres://192.0.2.10/db",
        "postgres://[2001:db8::1]/db",
        "postgres://db.example/db",
    ] {
        assert!(
            disposable_test_url(Some("yes"), Some(url)).is_err(),
            "accepted non-loopback URL {url}"
        );
    }
}

#[test]
fn dispatcher_postgres_accepts_parsed_loopback_urls() {
    for url in [
        "postgres://localhost/db",
        "postgres://127.0.0.1/db",
        "postgres://[::1]/db",
    ] {
        assert_eq!(
            disposable_test_url(Some("yes"), Some(url)).as_deref().ok(),
            Some(url)
        );
    }
}

#[test]
fn dispatcher_postgres_schema_names_are_isolated_and_valid() {
    let first = isolated_schema_name("two-worker-race");
    let second = isolated_schema_name("two-worker-race");
    assert_ne!(first, second);
    for schema in [first, second] {
        assert!(schema.len() <= 63);
        assert!(schema.starts_with("dispatcher_"));
        assert!(
            schema
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        );
    }
}

#[tokio::test]
async fn dispatcher_starts_with_no_slots() -> TestResult {
    let dispatcher = Dispatcher::new("owner-a", lazy_pool()?);
    assert_eq!(dispatcher.owner(), "owner-a");
    assert_eq!(
        dispatcher.slots(),
        SlotsInUse {
            run: 0,
            interactive: 0,
            bookkeeping: 0
        }
    );
    Ok(())
}

#[tokio::test]
async fn cycle_lease_spans_the_lease_window() -> TestResult {
    let dispatcher = Dispatcher::new("owner-a", lazy_pool()?);
    let lease = dispatcher.cycle_lease(T0);
    assert_eq!(lease.owner_id, "owner-a");
    assert_eq!(lease.now_ms, T0);
    assert_eq!(lease.lease_expires_at_ms, T0 + LEASE_MS);
    assert_eq!(LEASE_MS, LEASE);
    assert_eq!(
        dispatcher.cycle_lease(i64::MAX).lease_expires_at_ms,
        i64::MAX
    );
    Ok(())
}

#[tokio::test]
async fn wake_before_start_is_ignored() -> TestResult {
    let mut dispatcher = Dispatcher::new("owner-a", lazy_pool()?);
    assert_eq!(dispatcher.wake(), WakeAction::Ignored);
    Ok(())
}

#[tokio::test]
async fn wake_while_idle_starts_a_cycle_and_coalesces() -> TestResult {
    let mut dispatcher = Dispatcher::new("owner-a", lazy_pool()?);
    dispatcher.start();
    assert_eq!(dispatcher.wake(), WakeAction::StartCycle);
    assert_eq!(dispatcher.wake(), WakeAction::Coalesced);
    assert_eq!(dispatcher.wake(), WakeAction::Coalesced);
    assert!(dispatcher.finish_cycle());
    assert!(!dispatcher.finish_cycle());
    assert_eq!(dispatcher.wake(), WakeAction::StartCycle);
    dispatcher.stop();
    assert_eq!(dispatcher.wake(), WakeAction::Ignored);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn dispatcher_schema_is_removed_when_test_body_fails() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("body-failure-cleanup").await?;
    let body_result: TestResult = Err("injected test-body failure".into());
    drop(pool);
    drop(cleanup);
    assert!(body_result.is_err());

    let opt_in = std::env::var("SCARLETT_TEST_DISPOSABLE_DB").ok();
    let url = std::env::var("SCARLETT_PG_TEST_URL").ok();
    let url = disposable_test_url(opt_in.as_deref(), url.as_deref())?;
    let admin = PgPool::connect(&url).await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
            .bind(schema)
            .fetch_one(&admin)
            .await?;
    admin.close().await;
    assert!(!exists, "failed test body must not leave its schema behind");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn future_decision_does_not_block_ready_decision_across_workers() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("due-time-order").await?;
    let mut future = automated_seed(1);
    future.available_ms = T0 + LEASE;
    seed_decision(&pool, future).await?;
    seed_decision(&pool, automated_seed(2)).await?;

    let mut worker_a = Dispatcher::new("owner-a", pool.clone());
    let mut worker_b = Dispatcher::new("owner-b", pool.clone());
    let (claims_a, claims_b) = tokio::join!(worker_a.run_cycle(T0), worker_b.run_cycle(T0));
    let claims_a = claims_a?;
    let claims_b = claims_b?;
    let claims = [claims_a, claims_b];
    let claimed: Vec<_> = claims.iter().flat_map(claimed_ids).collect();
    assert_eq!(
        claimed,
        vec![uuid(2)],
        "only the immediately eligible decision may be claimed"
    );

    let (future_status, future_attempts): (String, i32) = sqlx::query_as(
        "SELECT status, attempts FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    assert_eq!(future_status, "pending");
    assert_eq!(future_attempts, 0);

    let (ready_status, ready_attempts): (String, i32) = sqlx::query_as(
        "SELECT status, attempts FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(2))
    .fetch_one(&pool)
    .await?;
    assert_eq!(ready_status, "leased");
    assert_eq!(ready_attempts, 1);

    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn supported_cycle_claims_scoped_rows_for_each_organization() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("supported-org-scope").await?;
    for (n, org, project) in [(1, "local", "proj-local"), (2, "org-1", "proj-foreign")] {
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (
                id, org_id, factory_project_id, evaluation_id, idempotency_key,
                causal_chain, work_item_id, decision, status, attempts, available_at,
                created_at, updated_at)
             VALUES ($1::uuid, $2, $3, 'eval-1', $4, '[]', 'work-1',
                '{\"type\":\"invokeSkill\"}', 'pending', 0,
                to_timestamp($5::float8 / 1000.0),
                to_timestamp($5::float8 / 1000.0), to_timestamp($5::float8 / 1000.0))",
        )
        .bind(uuid(n))
        .bind(org)
        .bind(project)
        .bind(format!("key-{n}"))
        .bind(T0 as f64)
        .execute(&pool)
        .await?;

        sqlx::query(
            "INSERT INTO factory_pending_starts (
                id, org_id, factory_project_id, binding_id, kickoff_key, message,
                status, attempts, available_at, created_at, updated_at)
             VALUES ($1::uuid, $2, $3, 'binding-1', $4, 'start run', 'pending', 0,
                to_timestamp($5::float8 / 1000.0),
                to_timestamp($5::float8 / 1000.0), to_timestamp($5::float8 / 1000.0))",
        )
        .bind(uuid(n + 10))
        .bind(org)
        .bind(project)
        .bind(format!("kickoff-{n}"))
        .bind(T0 as f64)
        .execute(&pool)
        .await?;
    }

    let mut dispatcher = Dispatcher::new("owner-a", pool.clone()).with_supported_claims();
    let claims = dispatcher.run_cycle(T0).await?;
    assert_eq!(claimed_ids(&claims), vec![uuid(1), uuid(2)]);
    let mut scope: Vec<_> = claims.pending_starts.iter()
        .map(|row| (row.org_id.as_str(), row.factory_project_id.as_str())).collect();
    scope.sort_unstable();
    assert_eq!(scope, [("local", "proj-local"), ("org-1", "proj-foreign")]);


    let decision_rows: Vec<(String, String, i32)> = sqlx::query_as(
        "SELECT org_id, status, attempts FROM factory_deferred_decisions ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        decision_rows,
        vec![
            ("local".to_owned(), "leased".to_owned(), 1),
            ("org-1".to_owned(), "leased".to_owned(), 1),
        ]
    );

    let pending_rows: Vec<(String, String, i32)> =
        sqlx::query_as("SELECT org_id, status, attempts FROM factory_pending_starts ORDER BY id")
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        pending_rows,
        vec![
            ("local".to_owned(), "leased".to_owned(), 1),
            ("org-1".to_owned(), "leased".to_owned(), 1),
        ]
    );

    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn two_workers_race_one_ready_queue_produces_exactly_one_lease() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("two-worker-race").await?;
    seed_decision(&pool, automated_seed(1)).await?;

    let mut worker_a = Dispatcher::new("owner-a", pool.clone());
    let mut worker_b = Dispatcher::new("owner-b", pool.clone());
    let (claims_a, claims_b) = tokio::join!(worker_a.run_cycle(T0), worker_b.run_cycle(T0));
    let claims_a = claims_a?;
    let claims_b = claims_b?;

    let total = claims_a.decisions.len() + claims_b.decisions.len();
    assert_eq!(
        total, 1,
        "exactly one worker may claim the single ready decision"
    );
    let winner = if claims_a.decisions.len() == 1 {
        "owner-a"
    } else {
        "owner-b"
    };
    let loser_slots = if winner == "owner-a" {
        worker_b.slots()
    } else {
        worker_a.slots()
    };
    assert_eq!(
        loser_slots,
        SlotsInUse {
            run: 0,
            interactive: 0,
            bookkeeping: 0
        },
        "the losing worker holds no slot"
    );

    let (lease_owner, attempts, status): (Option<String>, i32, String) = sqlx::query_as(
        "SELECT lease_owner, attempts, status FROM factory_deferred_decisions WHERE id = $1::uuid",
    )
    .bind(uuid(1))
    .fetch_one(&pool)
    .await?;
    let lease_owner = lease_owner.ok_or("claim token missing")?;
    assert!(lease_owner.starts_with(&format!("{winner}:")));
    assert_eq!(
        scarlett_runtime::pg::factory_dispatch_leases::claim_generation(&lease_owner)
            .map(|generation| generation.get()),
        Some(1)
    );
    assert_eq!(attempts, 1);
    assert_eq!(status, "leased");

    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn wake_while_idle_is_not_lost() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("wake-idle").await?;
    seed_decision(&pool, automated_seed(1)).await?;

    let mut dispatcher = Dispatcher::new("owner-a", pool.clone());
    dispatcher.start();
    assert_eq!(dispatcher.wake(), WakeAction::StartCycle);

    let claims = dispatcher.run_cycle(T0).await?;
    assert_eq!(claimed_ids(&claims), vec![uuid(1)]);
    assert_eq!(claims.slots.run, 1);
    assert!(claims.busy);

    let lease_owner = claims.decisions[0]
        .row
        .lease_owner
        .as_deref()
        .ok_or("claim token missing")?;
    complete_deferred_decision(&pool, identity(&uuid(1), lease_owner), T0)
        .await?
        .ok_or("valid claim token completes row")?;
    dispatcher.release(Slot::Run);
    seed_decision(&pool, automated_seed(2)).await?;

    assert_eq!(dispatcher.wake(), WakeAction::Coalesced);
    assert!(dispatcher.finish_cycle());

    let second = dispatcher.run_cycle(T0 + 1).await?;
    assert_eq!(claimed_ids(&second), vec![uuid(2)]);
    assert_eq!(second.slots.run, 1);

    assert!(!dispatcher.finish_cycle());
    assert_eq!(dispatcher.wake(), WakeAction::StartCycle);

    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn kill_restart_recovers_expired_lease() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("kill-restart").await?;
    seed_decision(&pool, automated_seed(1)).await?;
    let id = uuid(1);

    let mut first = Dispatcher::new("owner-a", pool.clone());
    let claims = first.run_cycle(T0).await?;
    assert_eq!(claimed_ids(&claims), vec![id.clone()]);
    assert_eq!(claims.slots.run, 1);
    let retry_now_ms: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000)::bigint - $1")
            .bind(LEASE)
            .fetch_one(&pool)
            .await?;
    sqlx::query(
        "UPDATE factory_deferred_decisions \
         SET lease_expires_at = clock_timestamp() - interval '1 second' \
         WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await?;

    let mut second = Dispatcher::new("owner-b", pool.clone());
    let reclaimed = second.run_cycle(retry_now_ms).await?;
    assert_eq!(claimed_ids(&reclaimed), vec![id.clone()]);
    assert_eq!(reclaimed.decisions[0].row.attempts, 2);
    let owner = reclaimed.decisions[0]
        .row
        .lease_owner
        .as_deref()
        .ok_or("reclaim token missing")?;
    assert!(owner.starts_with("owner-b:"));
    assert_eq!(
        scarlett_runtime::pg::factory_dispatch_leases::claim_generation(owner)
            .map(|generation| generation.get()),
        Some(2)
    );

    let stale = claims.decisions[0]
        .row
        .lease_owner
        .as_deref()
        .ok_or("stale token missing")?;
    let fenced = complete_deferred_decision(&pool, identity(&id, stale), retry_now_ms).await?;
    assert!(
        fenced.is_none(),
        "the dead owner must not settle a reclaimed lease"
    );

    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "subprocess fixture for committed_dispatch_claim_recovers_after_process_death_before_worker_ack"]
async fn dispatch_claim_child_before_worker_ack() -> TestResult {
    let Ok(schema) = std::env::var("SCARLETT_DISPATCH_TEST_CHILD_SCHEMA") else {
        return Ok(());
    };
    assert!(schema.starts_with("dispatcher_process_death_"));
    assert!(
        schema
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    );
    let opt_in = std::env::var("SCARLETT_TEST_DISPOSABLE_DB").ok();
    let url = std::env::var("SCARLETT_PG_TEST_URL").ok();
    let url = disposable_test_url(opt_in.as_deref(), url.as_deref())?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .after_connect(move |connection, _| {
            let statement = format!("SET search_path TO {schema}");
            Box::pin(async move {
                sqlx::query(&statement).execute(connection).await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    let claims = Dispatcher::new("first-process-epoch", pool)
        .run_cycle(T0)
        .await?;
    assert_eq!(claimed_ids(&claims), vec![uuid(1)]);
    let owner = claims.decisions[0]
        .row
        .lease_owner
        .as_deref()
        .ok_or("missing claim")?;
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "\ncommitted-claim:{owner}")?;
    stdout.flush()?;
    drop(stdout);
    std::future::pending::<()>().await;
    Ok(())
}

async fn kill_after_committed_claim(pool: &PgPool, schema: &str) -> Result<String, Box<dyn Error>> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::{Duration, timeout};
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "dispatcher_runtime::dispatch_claim_child_before_worker_ack",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env("SCARLETT_DISPATCH_TEST_CHILD_SCHEMA", schema)
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("missing child stdout")?).lines();
    let owner = timeout(Duration::from_secs(5), async {
        while let Some(line) = lines.next_line().await? {
            if let Some(owner) = line.strip_prefix("committed-claim:") {
                return Ok::<_, Box<dyn Error>>(owner.to_owned());
            }
        }
        Err("child exited without a committed claim".into())
    })
    .await??;
    let committed: (String, i64, bool) = sqlx::query_as(
        "SELECT lease_owner,claim_generation,completed_at IS NULL FROM factory_deferred_decisions WHERE id=$1::uuid",
    )
    .bind(uuid(1)).fetch_one(pool).await?;
    assert_eq!(committed, (owner.clone(), 1, true));
    child.start_kill()?;
    let status = timeout(Duration::from_secs(5), child.wait()).await??;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9));
    }
    #[cfg(not(unix))]
    assert!(!status.success());
    Ok(owner)
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn committed_dispatch_claim_recovers_after_process_death_before_worker_ack() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("process_death").await?;
    seed_decision(&pool, automated_seed(1)).await?;
    sqlx::raw_sql(
        "CREATE TABLE worker_effects (decision_id uuid NOT NULL, claim_generation bigint NOT NULL);
         CREATE FUNCTION record_effect() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN INSERT INTO worker_effects VALUES (NEW.id, NEW.claim_generation); RETURN NEW; END $$;
         CREATE TRIGGER durable_worker_effect AFTER UPDATE ON factory_deferred_decisions
         FOR EACH ROW WHEN (NEW.status = 'succeeded') EXECUTE FUNCTION record_effect();",
    )
    .execute(&pool)
    .await?;
    let stale = kill_after_committed_claim(&pool, &schema).await?;
    let id = uuid(1);
    let mut replacement = Dispatcher::new("replacement-process-epoch", pool.clone());
    assert!(
        replacement
            .run_cycle(T0 + LEASE)
            .await?
            .decisions
            .is_empty()
    );
    sqlx::query("UPDATE factory_deferred_decisions SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id=$1::uuid")
        .bind(&id).execute(&pool).await?;
    let grants = replacement.run_cycle(T0 + LEASE).await?;
    assert_eq!(claimed_ids(&grants), vec![id.clone()]);
    let owner = grants.decisions[0]
        .row
        .lease_owner
        .as_deref()
        .ok_or("missing replacement claim")?;
    assert!(owner.starts_with("replacement-process-epoch:"));
    assert_eq!(
        scarlett_runtime::pg::factory_dispatch_leases::claim_generation(owner).map(|g| g.get()),
        Some(2)
    );
    assert!(
        complete_deferred_decision(&pool, identity(&id, &stale), T0 + LEASE)
            .await?
            .is_none()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM worker_effects")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    assert!(
        complete_deferred_decision(&pool, identity(&id, owner), T0 + LEASE)
            .await?
            .is_some()
    );
    assert!(
        complete_deferred_decision(&pool, identity(&id, owner), T0 + LEASE)
            .await?
            .is_none()
    );
    replacement.release(Slot::Run);
    assert!(
        replacement
            .run_cycle(T0 + LEASE)
            .await?
            .decisions
            .is_empty()
    );
    let effects: Vec<(String, i64)> =
        sqlx::query_as("SELECT decision_id::text,claim_generation FROM worker_effects")
            .fetch_all(&pool)
            .await?;
    assert_eq!(effects, vec![(id, 2)]);
    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn shutdown_restart_recovers_an_expired_pending_start_lease() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("pending-restart").await?;
    let id = uuid(1);
    sqlx::query(
        "INSERT INTO factory_pending_starts (
            id, org_id, factory_project_id, binding_id, kickoff_key, message, status,
            attempts, available_at, created_at, updated_at)
         VALUES ($1::uuid, $2, $3, 'binding-1', 'kickoff-1', 'start run', 'pending', 0,
            to_timestamp($4::float8 / 1000.0), to_timestamp($4::float8 / 1000.0),
            to_timestamp($4::float8 / 1000.0))",
    )
    .bind(&id)
    .bind(ORG)
    .bind(PROJECT)
    .bind(T0 as f64)
    .execute(&pool)
    .await?;

    let first = claim_pending_starts(
        &pool,
        LeaseClaim {
            owner_id: "owner-a",
            now_ms: T0,
            lease_expires_at_ms: T0 + LEASE,
            limit: 1,
        },
    )
    .await?;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].attempts, 1);
    assert!(
        first[0]
            .lease_owner
            .as_deref()
            .is_some_and(|owner| owner.starts_with("owner-a:"))
    );
    let retry_now_ms: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000)::bigint - $1")
            .bind(LEASE)
            .fetch_one(&pool)
            .await?;
    sqlx::query(
        "UPDATE factory_pending_starts \
         SET lease_expires_at = clock_timestamp() - interval '1 second' \
         WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await?;

    let restarted = claim_pending_starts(
        &pool,
        LeaseClaim {
            owner_id: "owner-b",
            now_ms: retry_now_ms,
            lease_expires_at_ms: retry_now_ms + LEASE,
            limit: 1,
        },
    )
    .await?;
    assert_eq!(restarted.len(), 1);
    assert_eq!(restarted[0].id, id);
    assert_eq!(restarted[0].attempts, 2);
    assert!(
        complete_pending_start(
            &pool,
            identity(
                &id,
                first[0]
                    .lease_owner
                    .as_deref()
                    .ok_or("first owner claim token missing")?
            ),
            retry_now_ms
        )
        .await?
        .is_none()
    );
    assert!(
        restarted[0]
            .lease_owner
            .as_deref()
            .is_some_and(|owner| owner.starts_with("owner-b:"))
    );
    let stale = first[0]
        .lease_owner
        .as_deref()
        .ok_or("first owner claim token missing")?;
    let current = restarted[0]
        .lease_owner
        .as_deref()
        .ok_or("restarted claim token missing")?;
    assert_ne!(stale, current);
    assert_eq!(
        scarlett_runtime::pg::factory_dispatch_leases::claim_generation(stale)
            .map(|generation| generation.get()),
        Some(1)
    );
    assert_eq!(
        scarlett_runtime::pg::factory_dispatch_leases::claim_generation(current)
            .map(|generation| generation.get()),
        Some(2)
    );
    assert!(
        complete_pending_start(&pool, identity(&id, stale), retry_now_ms)
            .await?
            .is_none()
    );
    assert!(
        complete_pending_start(&pool, identity(&id, current), T0 + LEASE + 1)
            .await?
            .is_some()
    );

    drop_schema(pool, &schema, cleanup).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn full_slots_block_claims_until_a_slot_is_released() -> TestResult {
    let (pool, schema, cleanup) = fresh_pool("release-slot").await?;
    for n in 1..=10 {
        seed_decision(&pool, automated_seed(n)).await?;
    }

    let mut dispatcher = Dispatcher::new("owner-a", pool.clone());
    let first = dispatcher.run_cycle(T0).await?;
    assert_eq!(first.decisions.len(), 10);
    assert_eq!(first.slots.run, 10);

    seed_decision(&pool, automated_seed(11)).await?;
    let blocked = dispatcher.run_cycle(T0 + 1).await?;
    assert!(
        blocked.decisions.is_empty(),
        "a full dispatcher must not claim more work"
    );
    assert_eq!(blocked.slots.run, 10);

    for claimed in &first.decisions {
        complete_deferred_decision(
            &pool,
            identity(
                &claimed.row.id,
                claimed
                    .row
                    .lease_owner
                    .as_deref()
                    .ok_or("claim token missing")?,
            ),
            T0,
        )
        .await?;
        dispatcher.release(claimed.slot);
    }
    assert_eq!(dispatcher.slots().run, 0);

    let third = dispatcher.run_cycle(T0 + 2).await?;
    assert_eq!(claimed_ids(&third), vec![uuid(11)]);
    assert_eq!(third.slots.run, 1);

    drop_schema(pool, &schema, cleanup).await
}
