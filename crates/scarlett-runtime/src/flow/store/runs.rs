use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::codec::pack;
use super::shard;
use super::types::{Lease, MAX_PAYLOAD, ShardLease, validate_json};

pub async fn start(
    pool: &PgPool,
    project: &str,
    key: &str,
    graph: &str,
    version: i32,
    input: &str,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    validate_json(graph, 1_048_576)?;
    let compiled = super::codec::pack_graph(graph)?;
    start_compiled(pool, project, key, graph, &compiled, version, input, parent).await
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
    if project.is_empty()
        || project.len() > 256
        || key.is_empty()
        || key.len() > 256
        || source.len() > 1_048_576
        || compiled.is_empty()
        || compiled.len() > super::codec::MAX_GRAPH_FRAME
    {
        return Err(sqlx::Error::Protocol("invalid start arguments".into()));
    }
    validate_json(input, MAX_PAYLOAD)?;
    let input_bytes = pack(input)?;
    let digest: [u8; 32] = Sha256::digest(compiled).into();
    let shard_id = shard::for_project(project);
    let mut tx = pool.begin().await?;
    let shard_row = sqlx::query("SELECT versions, (lease_owner IS NOT NULL AND lease_until > clock_timestamp()) AS live FROM flow.shard WHERE shard = $1 FOR UPDATE")
        .bind(shard_id)
        .fetch_one(&mut *tx)
        .await?;
    let versions: Vec<i32> = shard_row.try_get("versions")?;
    let live_owner: bool = shard_row.try_get("live")?;
    if let Some(row) = sqlx::query("SELECT run_id, graph_digest, engine_version, parent_run FROM flow.run WHERE project_id = $1 AND start_key = $2 FOR SHARE").bind(project).bind(key).fetch_optional(&mut *tx).await? {
        let run_id: Uuid = row.try_get("run_id")?;
        let old_digest: Vec<u8> = row.try_get("graph_digest")?;
        let old_version: i32 = row.try_get("engine_version")?;
        let old_parent: Option<Uuid> = row.try_get("parent_run")?;
        let old_input: Option<Vec<u8>> = sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'").bind(run_id).fetch_optional(&mut *tx).await?;
        if old_digest != digest || old_version != version || old_parent != parent || old_input.as_deref() != Some(input_bytes.as_slice()) { return Err(sqlx::Error::Protocol("start conflict".into())); }
        tx.commit().await?;
        return Ok(run_id);
    }
    if live_owner && !versions.contains(&version) {
        return Err(sqlx::Error::Protocol("unsupported engine version".into()));
    }
    if let Some(parent_id) = parent {
        let parent_status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM flow.run WHERE run_id = $1 AND project_id = $2 FOR SHARE",
        )
        .bind(parent_id)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await?;
        if parent_status.as_deref() != Some("running") {
            return Err(sqlx::Error::Protocol("terminal parent".into()));
        }
        let depth: Option<i32> = sqlx::query_scalar("WITH RECURSIVE c(run_id,parent_run,depth) AS (SELECT run_id,parent_run,0 FROM flow.run WHERE run_id=$1 AND project_id=$2 UNION ALL SELECT r.run_id,r.parent_run,c.depth+1 FROM flow.run r JOIN c ON r.run_id=c.parent_run WHERE r.project_id=$2 AND c.depth<8) SELECT max(depth) FROM c").bind(parent_id).bind(project).fetch_one(&mut *tx).await?;
        if depth.is_none() || depth >= Some(8) {
            return Err(sqlx::Error::Protocol("parent depth limit".into()));
        }
    }
    let mut graph_pinned = false;
    for _ in 0..2 {
        if sqlx::query("SELECT digest FROM flow.graph WHERE digest = $1 FOR KEY SHARE")
            .bind(digest.as_slice())
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
        {
            graph_pinned = true;
            break;
        }
        let inserted_graph = sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES ($1,$2,$3) ON CONFLICT (digest) DO NOTHING")
            .bind(digest.as_slice())
            .bind(source)
            .bind(compiled)
            .execute(&mut *tx)
            .await?;
        if inserted_graph.rows_affected() > 0 {
            graph_pinned = true;
            break;
        }
    }
    if !graph_pinned {
        return Err(sqlx::Error::Protocol(
            "graph unavailable during start".into(),
        ));
    }
    let run_id = Uuid::new_v4();
    let inserted = sqlx::query("INSERT INTO flow.run (run_id,shard,project_id,start_key,graph_digest,engine_version,parent_run) VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT (project_id,start_key) DO NOTHING").bind(run_id).bind(shard_id).bind(project).bind(key).bind(digest.as_slice()).bind(version).bind(parent).execute(&mut *tx).await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol("concurrent start conflict".into()));
    }
    sqlx::query("INSERT INTO flow.inbox (shard,run_id,dedupe_key,body) VALUES ($1,$2,'start',$3)")
        .bind(shard_id)
        .bind(run_id)
        .bind(input_bytes)
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
        .bind(shard_id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(run_id)
}

pub async fn view(
    pool: &PgPool,
    lease: &ShardLease,
    run_id: Uuid,
) -> Result<Option<Lease>, sqlx::Error> {
    let row = sqlx::query("SELECT r.run_id,r.shard,r.execution,r.next_seq,s.lease_no,r.graph_digest,r.engine_version FROM flow.run r JOIN flow.shard s ON s.shard=r.shard WHERE r.run_id=$1 AND r.shard=$2 AND r.status='running' AND s.lease_no=$3 AND s.lease_owner=$4 AND s.lease_until>clock_timestamp()").bind(run_id).bind(lease.shard).bind(lease.lease_no).bind(&lease.owner).fetch_optional(pool).await?;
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
