use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

const MAX_IDENTITY: usize = 256 * 1024;
const MAX_OBSERVATION: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub build: String,
    pub digest: String,
    pub seed: u64,
    pub inputs: Value,
    pub faults: Value,
    pub reproducer: String,
}

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned())
}

fn validate(identity: &Identity) -> Result<(), sqlx::Error> {
    if identity.build.is_empty() || identity.reproducer.is_empty()
        || identity.digest.len() != 64
        || !identity.digest.bytes().all(|b| b.is_ascii_hexdigit())
        || identity.inputs.is_null() || identity.faults.is_null()
    {
        return Err(invalid("incomplete recovery identity"));
    }
    let bytes = serde_json::to_vec(identity).map_err(|_| invalid("invalid recovery identity"))?;
    if bytes.len() > MAX_IDENTITY {
        return Err(invalid("recovery identity too large"));
    }
    Ok(())
}

async fn observe(tx: &mut Transaction<'_, Postgres>, project: &str, run: Uuid) -> Result<Value, sqlx::Error> {
    let row = sqlx::query(
        "SELECT jsonb_build_object(
           'run', jsonb_build_object('graph_digest', encode(r.graph_digest,'hex'), 'engine_version', r.engine_version,
             'execution', r.execution, 'next_seq', r.next_seq, 'status', r.status, 'result', encode(r.result,'hex')),
           'records', COALESCE((SELECT jsonb_agg(jsonb_build_array(x.execution,x.first_seq,x.count,encode(x.body,'hex'),x.reserved_microusd,x.settled_microusd) ORDER BY x.execution,x.first_seq)
             FROM flow.record x WHERE x.run_id=r.run_id), '[]'::jsonb),
           'steps', COALESCE((SELECT jsonb_agg(jsonb_build_array(s.execution,s.firing,s.attempt,s.state,s.reserved_microusd,s.record_seq) ORDER BY s.execution,s.firing,s.attempt)
             FROM flow.step s WHERE s.run_id=r.run_id), '[]'::jsonb),
           'effects', COALESCE((SELECT jsonb_agg(jsonb_build_array(e.execution,e.firing,e.attempt,e.claim_no,e.org_id,e.repository_id,e.remote,e.target,e.revision,e.parent,encode(e.outcome,'hex')) ORDER BY e.execution,e.firing,e.attempt,e.claim_no)
             FROM flow.effect_receipt e WHERE e.run_id=r.run_id AND e.project_id=r.project_id), '[]'::jsonb)
         ) AS observation FROM flow.run r WHERE r.project_id=$1 AND r.run_id=$2 FOR UPDATE"
    ).bind(project).bind(run).fetch_optional(&mut **tx).await?
        .ok_or_else(|| invalid("recovery run not found"))?;
    let observation: Value = row.try_get("observation")?;
    if serde_json::to_vec(&observation).map_err(|_| invalid("invalid recovery observation"))?.len() > MAX_OBSERVATION {
        return Err(invalid("recovery observation too large"));
    }
    Ok(observation)
}

pub async fn capture(pool: &PgPool, project: &str, run: Uuid, identity: &Identity) -> Result<(), sqlx::Error> {
    validate(identity)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    let observation = observe(&mut tx, project, run).await?;
    if observation["run"]["graph_digest"].as_str() != Some(identity.digest.as_str()) {
        return Err(invalid("recovery digest does not match run"));
    }
    let identity = serde_json::to_value(identity).map_err(|_| invalid("invalid recovery identity"))?;
    let inserted = sqlx::query("INSERT INTO flow.recovery_evidence(project_id,run_id,identity,observation) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
        .bind(project).bind(run).bind(identity).bind(observation).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 { return Err(invalid("recovery evidence already exists")); }
    tx.commit().await
}

pub async fn verify(pool: &PgPool, project: &str, run: Uuid, identity: &Identity) -> Result<(), sqlx::Error> {
    validate(identity)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    let observation = observe(&mut tx, project, run).await?;
    let row = sqlx::query("SELECT identity,observation FROM flow.recovery_evidence WHERE project_id=$1 AND run_id=$2")
        .bind(project).bind(run).fetch_optional(&mut *tx).await?
        .ok_or_else(|| invalid("recovery evidence missing"))?;
    let saved_identity: Value = row.try_get("identity")?;
    let saved_observation: Value = row.try_get("observation")?;
    let supplied = serde_json::to_value(identity).map_err(|_| invalid("invalid recovery identity"))?;
    if saved_identity != supplied || saved_observation != observation {
        return Err(invalid("recovery evidence diverged"));
    }
    tx.commit().await
}
