use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::budget;
use super::codec::pack;
use super::shard;
use super::types::{Lease, MAX_PAYLOAD, ShardLease, validate_json};

const MAX_NAME_BYTES: usize = 256;
const MAX_PARENT_DEPTH: i32 = 8;
const GRAPH_ATTEMPTS: usize = 2;

fn start_args_valid(project: &str, key: &str, source: &str, compiled: &[u8], version: i32) -> bool {
    assert!(MAX_NAME_BYTES > 0);
    assert!(scarlett_flow::limits::MAX_WORKFLOW_BYTES > 0);
    !project.is_empty()
        && project.len() <= MAX_NAME_BYTES
        && !key.is_empty()
        && key.len() <= MAX_NAME_BYTES
        && version > 0
        && source.len() <= scarlett_flow::limits::MAX_WORKFLOW_BYTES
        && !compiled.is_empty()
        && compiled.len() <= scarlett_flow::limits::MAX_WORKFLOW_BYTES
}

#[derive(Debug)]
pub enum StartError {
    InvalidArguments,
    Source(&'static str),
    Context(std::borrow::Cow<'static, str>),
    ContextTooLarge,
    Conflict,
    Retired,
    GraphUnavailable,
    RowVanished,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for StartError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<StartError> for sqlx::Error {
    fn from(error: StartError) -> Self {
        let message: String = match error {
            StartError::Database(error) => return error,
            StartError::InvalidArguments => "invalid start arguments".into(),
            StartError::Source(message) => message.into(),
            StartError::Context(message) => message.into_owned(),
            StartError::ContextTooLarge => "JSON payload exceeds limit".into(),
            StartError::Conflict => "start conflict".into(),
            StartError::Retired => "retired engine version".into(),
            StartError::GraphUnavailable => "graph unavailable during start".into(),
            StartError::RowVanished => "start row vanished after conflict".into(),
        };
        sqlx::Error::Protocol(message)
    }
}

pub enum Begun {
    Replayed(Uuid),
    Fresh(Box<Fresh>),
}

pub struct Fresh {
    pub tx: Transaction<'static, Postgres>,
    pub run_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub struct Accepted {
    pub run_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub graph_digest: [u8; 32],
    pub fresh: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Requested {
    pub run_id: Uuid,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub async fn start_compiled(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    compiled: &[u8],
    version: i32,
    input: &str,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    match begin_compiled(
        pool, project, key, source, compiled, version, input, parent, None,
    )
    .await?
    {
        Begun::Replayed(run_id) => Ok(run_id),
        Begun::Fresh(fresh) => {
            let Fresh { tx, run_id, .. } = *fresh;
            tx.commit().await?;
            Ok(run_id)
        }
    }
}

pub async fn start_compiled_with_id(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    compiled: &[u8],
    version: i32,
    input: &str,
    parent: Option<Uuid>,
    requested: Option<Requested>,
) -> Result<Uuid, sqlx::Error> {
    match begin_compiled_with_id(
        pool, project, key, source, compiled, version, input, parent, requested,
    )
    .await?
    {
        Begun::Replayed(run_id) => Ok(run_id),
        Begun::Fresh(fresh) => {
            let Fresh { tx, run_id, .. } = *fresh;
            tx.commit().await?;
            Ok(run_id)
        }
    }
}

pub async fn begin_compiled_with_id(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    compiled: &[u8],
    version: i32,
    input: &str,
    parent: Option<Uuid>,
    requested: Option<Requested>,
) -> Result<Begun, StartError> {
    begin_compiled(
        pool, project, key, source, compiled, version, input, parent, requested,
    )
    .await
}

pub async fn begin_compiled(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    compiled: &[u8],
    version: i32,
    input: &str,
    parent: Option<Uuid>,
    requested: Option<Requested>,
) -> Result<Begun, StartError> {
    let mut tx = pool.begin().await?;
    let accepted = begin_compiled_in(
        &mut tx, project, key, source, compiled, version, input, parent, requested,
    )
    .await?;
    if accepted.fresh {
        return Ok(Begun::Fresh(Box::new(Fresh {
            tx,
            run_id: accepted.run_id,
            created_at: accepted.created_at,
        })));
    }
    tx.rollback().await?;
    Ok(Begun::Replayed(accepted.run_id))
}

pub async fn begin_compiled_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: &str,
    source: &str,
    compiled: &[u8],
    version: i32,
    input: &str,
    parent: Option<Uuid>,
    requested: Option<Requested>,
) -> Result<Accepted, StartError> {
    if !start_args_valid(project, key, source, compiled, version) {
        return Err(StartError::InvalidArguments);
    }
    assert!(version > 0);
    assert!(compiled.len() <= scarlett_flow::limits::MAX_WORKFLOW_BYTES);
    if input.len() > MAX_PAYLOAD {
        return Err(StartError::ContextTooLarge);
    }
    validate_json(input, MAX_PAYLOAD)
        .map_err(|error| StartError::Context(error.to_string().into()))?;
    let input_bytes = pack(input).map_err(|_| StartError::ContextTooLarge)?;
    let digest: [u8; 32] = Sha256::digest(compiled).into();
    let pins = Pins {
        source,
        digest: &digest,
        version,
        parent,
        input: &input_bytes,
    };
    let slot = shard::for_project(project);
    let shard_id = shard::for_version(tx, slot, version).await?;
    let accepting: bool = sqlx::query_scalar(
        "SELECT accepting FROM flow.shard
         WHERE shard = $1 AND engine_version = $2 FOR NO KEY UPDATE",
    )
    .bind(shard_id)
    .bind(version)
    .fetch_one(&mut **tx)
    .await?;
    if let Some(row) = fetch_existing(tx, project, key).await? {
        return accepted(&row, &pins, false);
    }
    if !accepting {
        return Err(StartError::Retired);
    }
    if let Some(parent_id) = parent {
        assert_parent_child(tx, parent_id, project).await?;
    }
    if !pin_graph(tx, &digest, source, compiled).await? {
        return Err(StartError::GraphUnavailable);
    }
    let placement = Placement {
        shard_id,
        project,
        key,
        requested,
    };
    budget::provision_project(tx, project, 1_000_000_000_000).await?;
    let Some((run_id, created_at)) = insert_run(tx, &placement, &pins).await? else {
        let row = fetch_existing(tx, project, key)
            .await?
            .ok_or(StartError::RowVanished)?;
        return accepted(&row, &pins, false);
    };
    insert_inbox(tx, shard_id, run_id, input_bytes).await?;
    notify_shard(tx, shard_id).await?;
    Ok(Accepted {
        run_id,
        created_at,
        graph_digest: digest,
        fresh: true,
    })
}

fn accepted(
    row: &sqlx::postgres::PgRow,
    pins: &Pins<'_>,
    fresh: bool,
) -> Result<Accepted, StartError> {
    let digest = row.try_get::<&[u8], _>("graph_digest")?;
    let graph_digest: [u8; 32] = digest
        .try_into()
        .map_err(|_| StartError::GraphUnavailable)?;
    Ok(Accepted {
        run_id: check_pins(row, pins)?,
        created_at: row.try_get("created_at")?,
        graph_digest,
        fresh,
    })
}

struct Pins<'a> {
    source: &'a str,
    digest: &'a [u8; 32],
    version: i32,
    parent: Option<Uuid>,
    input: &'a [u8],
}

struct Placement<'a> {
    shard_id: i16,
    project: &'a str,
    key: &'a str,
    requested: Option<Requested>,
}

async fn fetch_existing(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: &str,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(!project.is_empty());
    assert!(!key.is_empty());
    let row = sqlx::query(
        "SELECT r.run_id, r.created_at, r.graph_digest, g.source, r.engine_version, r.parent_run, i.body
         FROM flow.run r
         JOIN flow.graph g ON g.digest = r.graph_digest
         LEFT JOIN flow.inbox i ON i.run_id = r.run_id AND i.dedupe_key = 'start'
         WHERE r.project_id = $1 AND r.start_key = $2 FOR SHARE OF r",
    )
    .persistent(false)
    .bind(project)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

fn check_pins(row: &sqlx::postgres::PgRow, pins: &Pins<'_>) -> Result<Uuid, StartError> {
    assert!(pins.version > 0);
    assert!(pins.digest.len() == 32);
    if row.try_get::<&str, _>("source")? != pins.source
        || row.try_get::<&[u8], _>("graph_digest")? != pins.digest.as_slice()
        || row.try_get::<i32, _>("engine_version")? != pins.version
        || row.try_get::<Option<Uuid>, _>("parent_run")? != pins.parent
        || row.try_get::<Option<&[u8]>, _>("body")? != Some(pins.input)
    {
        return Err(StartError::Conflict);
    }
    Ok(row.try_get("run_id")?)
}

async fn assert_parent_child(
    tx: &mut Transaction<'_, Postgres>,
    parent_id: Uuid,
    project: &str,
) -> Result<(), sqlx::Error> {
    assert!(!project.is_empty());
    let parent_status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM flow.run WHERE run_id = $1 AND project_id = $2 FOR SHARE",
    )
    .bind(parent_id)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await?;
    if !matches!(parent_status.as_deref(), Some("running") | Some("waiting-budget")) {
        return Err(sqlx::Error::Protocol("terminal parent".into()));
    }
    let depth: Option<i32> = sqlx::query_scalar("WITH RECURSIVE c(run_id,parent_run,depth) AS (SELECT run_id,parent_run,0 FROM flow.run WHERE run_id=$1 AND project_id=$2 UNION ALL SELECT r.run_id,r.parent_run,c.depth+1 FROM flow.run r JOIN c ON r.run_id=c.parent_run WHERE r.project_id=$2 AND c.depth<8) SELECT max(depth) FROM c")
        .bind(parent_id)
        .bind(project)
        .fetch_one(&mut **tx)
        .await?;
    if depth.is_none() || depth >= Some(MAX_PARENT_DEPTH) {
        return Err(sqlx::Error::Protocol("parent depth limit".into()));
    }
    let depth = match depth {
        Some(d) => d,
        None => 0,
    };
    assert!(depth >= 0);
    assert!(depth < MAX_PARENT_DEPTH);
    Ok(())
}

async fn pin_graph(
    tx: &mut Transaction<'_, Postgres>,
    digest: &[u8; 32],
    source: &str,
    compiled: &[u8],
) -> Result<bool, sqlx::Error> {
    assert!(!compiled.is_empty());
    assert!(compiled.len() <= scarlett_flow::limits::MAX_WORKFLOW_BYTES);
    for _ in 0..GRAPH_ATTEMPTS {
        if sqlx::query("SELECT digest FROM flow.graph WHERE digest = $1 FOR KEY SHARE")
            .bind(digest.as_slice())
            .fetch_optional(&mut **tx)
            .await?
            .is_some()
        {
            return Ok(true);
        }
        let inserted_graph = sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES ($1,$2,$3) ON CONFLICT (digest) DO NOTHING")
            .bind(digest.as_slice())
            .bind(source)
            .bind(compiled)
            .execute(&mut **tx)
            .await?;
        if inserted_graph.rows_affected() > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn insert_run(
    tx: &mut Transaction<'_, Postgres>,
    placement: &Placement<'_>,
    pins: &Pins<'_>,
) -> Result<Option<(Uuid, chrono::DateTime<chrono::Utc>)>, sqlx::Error> {
    assert!(pins.version > 0);
    assert!(pins.digest.len() == 32);
    let (run_id, created_at) = match placement.requested {
        Some(requested) => (requested.run_id, Some(requested.created_at)),
        None => (Uuid::new_v4(), None),
    };
    let inserted = sqlx::query("INSERT INTO flow.run (run_id,shard,project_id,start_key,graph_digest,engine_version,parent_run,created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,COALESCE($8::timestamptz,now())) ON CONFLICT (project_id,start_key) DO NOTHING RETURNING created_at")
        .bind(run_id)
        .bind(placement.shard_id)
        .bind(placement.project)
        .bind(placement.key)
        .bind(pins.digest.as_slice())
        .bind(pins.version)
        .bind(pins.parent)
        .bind(created_at)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = inserted else {
        return Ok(None);
    };
    Ok(Some((run_id, row.try_get("created_at")?)))
}

async fn insert_inbox(
    tx: &mut Transaction<'_, Postgres>,
    shard_id: i16,
    run_id: Uuid,
    input_bytes: Vec<u8>,
) -> Result<(), sqlx::Error> {
    assert!(!input_bytes.is_empty());
    assert!(!run_id.is_nil());
    sqlx::query("INSERT INTO flow.inbox (shard,run_id,dedupe_key,body) VALUES ($1,$2,'start',$3)")
        .bind(shard_id)
        .bind(run_id)
        .bind(input_bytes)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn notify_shard(
    tx: &mut Transaction<'_, Postgres>,
    shard_id: i16,
) -> Result<(), sqlx::Error> {
    assert!(shard_id >= 0);
    sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
        .bind(shard_id.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn view(
    pool: &PgPool,
    lease: &ShardLease,
    run_id: Uuid,
) -> Result<Option<Lease>, sqlx::Error> {
    assert!(!lease.owner.is_empty());
    assert!(lease.lease_no >= 1);
    let row = sqlx::query(
        "SELECT r.run_id, r.shard, r.execution, r.next_seq, s.lease_no, r.graph_digest, r.engine_version
         FROM flow.run r JOIN flow.shard s USING (shard, engine_version)
         WHERE r.run_id = $1 AND r.shard = $2 AND r.status IN ('running','waiting-budget')
           AND s.lease_no = $3 AND s.lease_owner = $4 AND s.lease_until > clock_timestamp()",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Lease {
        shard: row.try_get("shard")?,
        run_id: row.try_get("run_id")?,
        execution: row.try_get("execution")?,
        next_seq: row.try_get("next_seq")?,
        lease_no: row.try_get("lease_no")?,
        owner: lease.owner.clone(),
        digest: row.try_get("graph_digest")?,
        version: row.try_get("engine_version")?,
    }))
}
