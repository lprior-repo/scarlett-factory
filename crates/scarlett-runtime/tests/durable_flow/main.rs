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
mod cold_page;
mod cold_resume;
mod collision;
mod contended;
mod controls;
mod fencing;
mod grace_queue;
mod group;
mod group_faults;
mod history;
mod inbox;
mod limits;
mod lineage;
mod lock_deadlines;
mod machine_arbitration;
mod machines;
mod metrics;
mod mixed_budget;
mod mixed_queues;
mod mixed_shard;
mod notification;
mod overlap;
#[cfg(feature = "flow-engine")]
mod owner_budget;
#[cfg(feature = "flow-engine")]
mod owner_cascade;
#[cfg(feature = "flow-engine")]
mod owner_crowded;
#[cfg(feature = "flow-engine")]
mod owner_delivery;
#[cfg(feature = "flow-engine")]
mod owner_depth;
#[cfg(feature = "flow-engine")]
mod owner_duplicate_decision;
#[cfg(feature = "flow-engine")]
mod owner_fanout;
#[cfg(feature = "flow-engine")]
mod owner_flow;
#[cfg(feature = "flow-engine")]
mod owner_grace;
#[cfg(feature = "flow-engine")]
mod owner_isolation;
mod owner_handoff;
#[cfg(feature = "flow-engine")]
mod owner_later;
#[cfg(feature = "flow-engine")]
mod owner_local;
#[cfg(feature = "flow-engine")]
mod owner_lost;
#[cfg(feature = "flow-engine")]
mod owner_notify;
#[cfg(feature = "flow-engine")]
mod owner_paid_acquire;
#[cfg(feature = "flow-engine")]
mod owner_receipt;
#[cfg(feature = "flow-engine")]
mod owner_redaction;
#[cfg(feature = "flow-engine")]
mod owner_recovery;
#[cfg(feature = "flow-engine")]
mod owner_reentry;
#[cfg(feature = "flow-engine")]
mod owner_release;
#[cfg(feature = "flow-engine")]
mod owner_retire;
#[cfg(feature = "flow-engine")]
mod owner_review;
#[cfg(all(feature = "flow-engine", target_os = "linux"))]
mod owner_roots;
#[cfg(feature = "flow-engine")]
mod owner_routing;
#[cfg(feature = "flow-engine")]
mod owner_sandbox;
#[cfg(feature = "flow-engine")]
mod owner_shadow;
#[cfg(feature = "flow-engine")]
mod owner_snapshot;
#[cfg(feature = "flow-engine")]
mod owner_timing;
#[cfg(feature = "flow-engine")]
mod owner_unstarted;
#[cfg(feature = "flow-engine")]
mod owner_versions;
#[cfg(feature = "flow-engine")]
mod owner_wait_id;
mod pressure;
mod price_rollback;
mod projects;
mod queue_depth;
mod reconcile;
mod recovery;
mod remote_ack;
mod renew_fences;
mod repeat;
mod reserve_handoff;
mod residual_timer;
mod retention;
mod scope_fence;
mod scopes;
mod shard;
mod snapshot_identity;
mod snapshot_owner;
mod snapshots;
mod start_wake;
mod stress;
mod takeover;
mod throughput;
mod timeout_race;
mod timers;
mod unapplied_gap;
mod version_release;
mod wait_race;
mod waits;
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
    Ok(db)
}

pub async fn lease(pool: &PgPool, run: Uuid, owner: &str) -> Result<Lease, sqlx::Error> {
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let existing = sqlx::query("SELECT lease_no, lease_owner, COALESCE(lease_until > clock_timestamp(), false) AS live FROM flow.shard WHERE shard = $1")
        .bind(shard_id)
        .fetch_optional(pool)
        .await?;
    if let Some(row) = existing {
        let live: bool = row.try_get("live")?;
        let current_owner: Option<String> = row.try_get("lease_owner")?;
        if live && current_owner.as_deref() == Some(owner) {
            let shard_lease = ShardLease {
                shard: shard_id,
                lease_no: row.try_get("lease_no")?,
                owner: owner.to_owned(),
            };
            if let Some(lease) = runs::view(pool, &shard_lease, run).await? {
                return Ok(lease);
            }
        }
        if live {
            return Err(sqlx::Error::Protocol(
                "shard owned by another worker".into(),
            ));
        }
    }
    let versions: Vec<i32> = sqlx::query_scalar("SELECT COALESCE(array_agg(DISTINCT engine_version), ARRAY[]::integer[]) FROM flow.run WHERE shard = $1 AND status = 'running'")
        .bind(shard_id)
        .fetch_one(pool)
        .await?;
    let versions = if versions.is_empty() {
        vec![1]
    } else {
        versions
    };
    let shard_lease = shard_store::claim(pool, shard_id, owner, &versions, 30_000)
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
    let run_id = runs::start(pool, "fk", "parent", "{}", 1, "{}", None).await?;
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
    let run_id = runs::start(pool, "binary", "exact", graph, 1, input, None).await?;
    let row = sqlx::query("SELECT g.digest, g.source, g.body FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let digest: Vec<u8> = row.try_get("digest")?;
    let source: String = row.try_get("source")?;
    let body: Vec<u8> = row.try_get("body")?;
    let expected = sha2::Sha256::digest(&pack(graph));
    assert_eq!(&digest[..], &expected[..]);
    assert_eq!(source, graph);
    assert_eq!(unpack(&body), graph);
    Ok(())
}
