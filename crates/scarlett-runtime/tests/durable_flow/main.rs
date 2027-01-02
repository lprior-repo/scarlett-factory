use std::str::FromStr;

use scarlett_runtime::flow::store::{
    codec, runs, shard as shard_store,
    types::{Lease, ShardLease},
};
use sha2::Digest;
use sqlx::{PgPool, Row, postgres::PgConnectOptions, postgres::PgPoolOptions};
use uuid::Uuid;

mod active_cap;
mod admission;
mod affinity;
mod arrival_race;
mod atomic;
mod binary;
mod budget;
mod cadence;
mod cancel;
mod child_halt;
mod claim_reuse;
mod claims;
#[cfg(target_os = "linux")]
mod cli_parallel_limit;
#[cfg(unix)]
mod cli_service;
mod cli_structured;
mod cold_page;
mod cold_resume;
mod collision;
mod commit_failure;
mod commit_ack_recovery;
mod contended;
mod controls;
mod crash_every_record;
mod crash_points;
mod store_conformance;
mod cutover;
mod deep_output;
mod decision_model;
#[path = "run_api_child.rs"]
mod run_api_child;
#[path = "run_api_gate.rs"]
mod run_api_gate;
mod fencing;
mod grace_queue;
mod group;
mod group_faults;
mod history;
mod holds;
mod inbox;
mod lease_busy;
mod limits;
mod legacy_lowering;
mod lineage;
mod lock_deadlines;
mod machine_arbitration;
mod machines;
mod metrics;
mod model_signals;
#[path = "agent_api_support.rs"]
mod agent_api_support;
mod execution_admission;
#[path = "agent_api_abort.rs"]
mod agent_api_abort;
#[path = "agent_api_restart.rs"]
mod agent_api_restart;
#[path = "agent_api_restart_shapes.rs"]
mod agent_api_restart_shapes;
mod owner_api_errors;
mod step_diagnostics;
#[path = "agent_api_fenced.rs"]
mod agent_api_fenced;
#[path = "agent_api_fenced_restart.rs"]
mod agent_api_fenced_restart;
#[path = "agent_api_fenced_resume.rs"]
mod agent_api_fenced_resume;
#[path = "agent_api_rejections.rs"]
mod agent_api_rejections;
#[path = "agent_api_parity.rs"]
mod agent_api_parity;
#[path = "agent_api_suspend.rs"]
mod agent_api_suspend;
#[path = "agent_api_suspend_scale.rs"]
mod agent_api_suspend_scale;
mod listed_behaviours_c;
mod native_acceptance;
mod yaml_iteration_recovery;
mod listed_behaviours_b;
mod mixed_budget;
mod mixed_queues;
mod mixed_shard;
mod notification;
mod overlap;
mod owner_budget;
mod owner_cascade;
mod owner_crowded;
mod owner_delivery;
mod owner_depth;
mod owner_duplicate_decision;
mod owner_fanout;
mod owner_flow;
mod owner_grace;
mod owner_handoff;
mod owner_isolation;
mod owner_later;
mod owner_local;
mod owner_lost;
mod owner_notify;
mod owner_acquire_inflight;
mod owner_admission;
mod owner_paid_acquire;
mod owner_readmit;
mod owner_receipt;
mod owner_recovery;
mod owner_redaction;
mod owner_reentry;
mod owner_release;
mod owner_retire;
mod owner_review;
#[cfg(target_os = "linux")]
mod owner_roots;
mod owner_routing;
mod owner_sandbox;
mod owner_scope_failure;
mod owner_scope_successor;
mod owner_shadow;
mod owner_snapshot;
mod owner_timing;
mod owner_inactivity_wait;
mod owner_timer_queue;
mod owner_unstarted;
mod owner_versions;
mod owner_wait_id;
mod owner_wide_fanout;
mod pressure;
mod price_rollback;
mod projects;
mod queue_depth;
mod reconcile;
mod recovery;
mod recovery_evidence;
mod remote_ack;
mod renew_fences;
mod repeat;
mod run_stream;
mod reserve_handoff;
mod recovery_scenarios;
mod residual_timer;
mod retention;
mod scope_fence;
mod scopes;
mod shard;
mod snapshot_identity;
mod snapshot_owner;
mod snapshots;
mod start_wake;
mod storage_faults;
mod stress;
mod takeover;
mod takeover_completion;
mod throughput;
mod timeout_race;
mod timers;
mod watchdog;
mod typed_inputs;
mod unapplied_gap;
mod verified_change;
mod version_release;
mod version_resume;
mod wait_race;
mod waits;
mod wide_effects;
mod workspaces;

pub struct Db {
    pub pool: PgPool,
    admin_options: PgConnectOptions,
    database: String,
}

impl Drop for Db {
    fn drop(&mut self) {
        let options = self.admin_options.clone();
        let database = self.database.clone();
        let thread = std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(_) => return,
            };
            runtime.block_on(async move {
                let admin = match sqlx::PgPool::connect_with(options).await {
                    Ok(admin) => admin,
                    Err(_) => return,
                };
                let identifier = format!("\"{}\"", database.replace('"', "\"\""));
                let statement = format!("DROP DATABASE IF EXISTS {identifier} WITH (FORCE)");
                let _ = sqlx::query(&statement).execute(&admin).await;
                admin.close().await;
            });
        });
        let _ = thread.join();
    }
}

pub async fn fixture() -> Result<Db, sqlx::Error> {
    let db = blank_fixture().await?;
    scarlett_runtime::flow::store::schema::install(&db.pool).await?;
    shard_store::provision(&db.pool, 1).await?;
    Ok(db)
}

async fn seed_run(
    pool: &PgPool,
    project: &str,
    key: &str,
    graph: &str,
    version: i32,
    input: &str,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    runs::start_compiled(
        pool,
        project,
        key,
        graph,
        graph.as_bytes(),
        version,
        input,
        parent,
    )
    .await
}

pub async fn lease(pool: &PgPool, run: Uuid, owner: &str) -> Result<Lease, sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let row = sqlx::query("SELECT engine_version, lease_no, lease_owner, COALESCE(lease_until > clock_timestamp(), false) AS live FROM flow.shard WHERE shard = $1")
        .bind(shard_id)
        .fetch_one(pool)
        .await?;
    if row.try_get::<bool, _>("live")? {
        let current_owner: Option<String> = row.try_get("lease_owner")?;
        if current_owner.as_deref() == Some(owner) {
            let shard_lease = ShardLease {
                shard: shard_id,
                lease_no: row.try_get("lease_no")?,
                owner: owner.to_owned(),
            };
            if let Some(lease) = runs::view(pool, &shard_lease, run).await? {
                return Ok(lease);
            }
        }
        return Err(sqlx::Error::Protocol("shard lease unavailable".into()));
    }
    let version: i32 = row.try_get("engine_version")?;
    let shard_lease = shard_store::claim(pool, shard_id, owner, &[version], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard unavailable".into()))?;
    if let Some(lease) = runs::view(pool, &shard_lease, run).await? {
        return Ok(lease);
    }
    Err(sqlx::Error::Protocol("run lease unavailable".into()))
}

pub async fn expire(pool: &PgPool, shard_id: i16) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second' WHERE shard = $1")
        .bind(shard_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub fn pack(text: &str) -> Vec<u8> {
    codec::pack(text).expect("codec pack")
}

pub fn unpack(bytes: &[u8]) -> String {
    codec::unpack(bytes).expect("codec unpack")
}

async fn blank_fixture() -> Result<Db, sqlx::Error> {
    let url = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL").map_err(|_| {
        sqlx::Error::Configuration(
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "SCARLETT_PG_WORKFLOW_TEST_URL is required for durable workflow tests",
            )
            .into(),
        )
    })?;
    let base = PgConnectOptions::from_str(&url)?.database("postgres");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(base.clone())
        .await?;
    let database = format!("scarlett_flow_{}", Uuid::new_v4().simple());
    let identifier = format!("\"{}\"", database.replace('"', "\"\""));
    let statement = format!("CREATE DATABASE {identifier}");
    sqlx::query(&statement).execute(&admin).await?;
    let options = base.clone().database(&database);
    let pool = PgPoolOptions::new()
        .max_connections(32)
        .connect_with(options)
        .await?;
    Ok(Db {
        pool,
        admin_options: base,
        database,
    })
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn install_is_idempotent_under_concurrency() -> Result<(), sqlx::Error> {
    let db = blank_fixture().await?;
    let pool = &db.pool;
    let results = tokio::join!(
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
        scarlett_runtime::flow::store::schema::install(pool),
    );
    let (a, b, c, d, e, f, g, h) = results;
    a?;
    b?;
    c?;
    d?;
    e?;
    f?;
    g?;
    h?;
    let row = sqlx::query(
        "SELECT udt_name FROM information_schema.columns WHERE table_schema = 'flow' AND table_name = 'record' AND column_name = 'body'",
    )
    .fetch_one(pool)
    .await?;
    let data_type: String = row.try_get("udt_name")?;
    assert_eq!(data_type, "bytea");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn step_shard_foreign_key_and_cascade() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let run_id = crate::seed_run(pool, "fk", "parent", "{}", 1, "{}", None).await?;
    let run_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let other_shard: i16 =
        sqlx::query_scalar("SELECT shard FROM flow.shard WHERE shard <> $1 ORDER BY shard LIMIT 1")
            .bind(run_shard)
            .fetch_one(pool)
            .await?;
    let bad = sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body) VALUES ($1, 0, 1, 0, $2, 'cpu', 'safe', $3)")
        .bind(run_id)
        .bind(other_shard)
        .bind(pack("{}"))
        .execute(pool)
        .await;
    let error = bad.expect_err("cross-shard step insert must fail");
    assert_eq!(
        error.as_database_error().and_then(|value| value.code()),
        Some(std::borrow::Cow::Borrowed("23503"))
    );
    sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body) VALUES ($1, 0, 2, 0, $2, 'cpu', 'safe', $3)")
        .bind(run_id)
        .bind(run_shard)
        .bind(pack("{}"))
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .execute(pool)
        .await?;
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(remaining, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn binary_graph_preserves_exact_bytes() -> Result<(), sqlx::Error> {
    let db = fixture().await?;
    let pool = &db.pool;
    let graph = "{  \"z\" : 1,\n \"a\" : [2, 3] }";
    let input = "{}";
    let run_id = crate::seed_run(pool, "binary", "exact", graph, 1, input, None).await?;
    let row = sqlx::query("SELECT g.digest, g.source, g.body FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let digest: Vec<u8> = row.try_get("digest")?;
    let source: String = row.try_get("source")?;
    let body: Vec<u8> = row.try_get("body")?;
    let expected = sha2::Sha256::digest(graph.as_bytes());
    assert_eq!(&digest[..], &expected[..]);
    assert_eq!(source, graph);
    assert_eq!(body, graph.as_bytes());
    Ok(())
}
