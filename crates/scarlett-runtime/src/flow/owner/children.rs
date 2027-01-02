use std::rc::Rc;

use scarlett_flow::engine::{Outcome, Status, Target};
use scarlett_flow::limits::{MAX_NESTED_RUN_DEPTH, MAX_PAYLOAD_BYTES, MAX_WORKFLOW_BYTES};
use scarlett_flow::{Event, graph::Graph};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::ENGINE_VERSION;
use crate::flow::steps::{self, Job, failure, results};
use crate::flow::store::types::{ShardLease, StepKey};
use crate::flow::store::{codec, holds, shard, waits};

const PAGE: usize = 64;
const PAGE_LIMIT: i64 = 64;
const MAX_PAGES: usize = 65_536;

const fn page_limit() -> i64 {
    PAGE_LIMIT
}

fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("invalid nested workflow".into())
}

fn job(body: &[u8]) -> Result<Job, sqlx::Error> {
    serde_json::from_str(&codec::unpack(body)?).map_err(|_| invalid())
}

struct Start {
    parent_digest: Vec<u8>,
    source: String,
    graph: Vec<u8>,
    digest: [u8; 32],
    body: Vec<u8>,
}

fn reference(config: &Value) -> Option<&str> {
    let mut fields = ["workflow", "name", "graph_digest", "digest"]
        .into_iter()
        .filter_map(|name| config.get(name));
    let value = fields.next()?.as_str()?;
    (fields.next().is_none() && !value.is_empty()).then_some(value)
}

fn refused(reason: &str) -> String {
    String::from(reason)
}

fn assemble(
    source: String,
    graph: &Graph,
    stored: Vec<u8>,
    context: Value,
    parent_digest: Vec<u8>,
) -> Result<Start, String> {
    if source.len() > MAX_WORKFLOW_BYTES || source.contains('\0') {
        return Err(refused(
            "child workflow source is too large or contains NUL",
        ));
    }
    if !results::safe(&context) {
        return Err(refused("child workflow input is not safe to store"));
    }
    if !graph.nodes.iter().all(|node| results::safe(&node.config)) {
        return Err(refused("child workflow config is not safe to store"));
    }
    if graph.nodes.iter().any(|node| node.kind.len() > 64 || steps::repeat(&node.kind).is_err()) {
        return Err(refused("child workflow has an unknown step kind"));
    }
    let context = scarlett_flow::yaml::inputs::resolve(graph, context)
        .map_err(|error| format!("child workflow input rejected: {error}"))?;
    if stored.len() > MAX_WORKFLOW_BYTES {
        return Err(refused("child workflow graph is too large"));
    }
    assert!(stored.len() <= MAX_WORKFLOW_BYTES);
    assert!(source.len() <= MAX_WORKFLOW_BYTES);
    let max_executions = u32::try_from(scarlett_flow::limits::MAX_EXECUTIONS)
        .map_err(|_| refused("execution limit out of range"))?;
    let event = Event::started(
        scarlett_flow::Rules::newest(),
        Rc::new(context),
        None,
        0,
        max_executions,
    );
    let body = serde_json::to_string(&event)
        .map_err(|_| refused("child workflow input cannot be encoded"))?;
    if body.len() > MAX_PAYLOAD_BYTES {
        return Err(refused("child workflow input is too large"));
    }
    assert!(body.len() <= MAX_PAYLOAD_BYTES);
    Ok(Start {
        parent_digest,
        source,
        digest: Sha256::digest(&stored).into(),
        graph: stored,
        body: codec::pack(&body).map_err(|_| refused("child workflow input cannot be packed"))?,
    })
}

fn compile(source: String, context: Value, parent_digest: Vec<u8>) -> Result<Start, String> {
    if source.len() > MAX_WORKFLOW_BYTES || source.contains('\0') {
        return Err(refused(
            "child workflow source is too large or contains NUL",
        ));
    }
    let checked = scarlett_flow::yaml::load(&source)
        .map_err(|error| format!("child workflow YAML is invalid: {error}"))?;
    let stored = serde_json::to_vec(checked.graph())
        .map_err(|_| refused("child workflow graph cannot be encoded"))?;
    assemble(source, checked.graph(), stored, context, parent_digest)
}

fn pinned(
    source: String,
    stored: Vec<u8>,
    digest: &[u8],
    context: Value,
    parent_digest: Vec<u8>,
) -> Result<Start, String> {
    let computed: [u8; 32] = Sha256::digest(&stored).into();
    if computed.as_slice() != digest {
        return Err(refused("stored child graph does not match its digest"));
    }
    let graph: Graph = serde_json::from_slice(&stored)
        .map_err(|_| refused("stored child graph cannot be read"))?;
    assemble(source, &graph, stored, context, parent_digest)
}

type Prepared = Result<Start, String>;

async fn approved_parent(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    node: &str,
    request: &str,
) -> Result<Result<Vec<u8>, String>, sqlx::Error> {
    let parent = sqlx::query(
        "WITH RECURSIVE lineage AS (
             SELECT parent_run, 0 AS depth FROM flow.run WHERE run_id=$1 AND project_id=$2
             UNION ALL
             SELECT p.parent_run, l.depth+1 FROM lineage l
             JOIN flow.run p ON p.run_id=l.parent_run AND p.project_id=$2
             WHERE l.depth+1 <= $3
         )
         SELECT g.digest, g.body FROM flow.run p JOIN flow.graph g ON g.digest=p.graph_digest
         WHERE p.run_id=$1 AND p.project_id=$2 AND p.engine_version=$4 AND sha256(g.body)=g.digest
           AND EXISTS (SELECT 1 FROM lineage WHERE parent_run IS NULL)",
    )
    .bind(key.run_id)
    .bind(project)
    .bind(match i32::try_from(MAX_NESTED_RUN_DEPTH) {
        Ok(depth) => depth,
        Err(_) => return Err(invalid()),
    })
    .bind(ENGINE_VERSION)
    .fetch_optional(pool)
    .await?;
    let Some(parent) = parent else {
        return Ok(Err(refused(
            "parent run is missing, too deeply nested or its graph is corrupt",
        )));
    };
    let digest: Vec<u8> = parent.try_get("digest")?;
    let graph: Graph = serde_json::from_slice(parent.try_get("body")?).map_err(|_| invalid())?;
    assert!(!digest.is_empty());
    assert!(!graph.nodes.is_empty());
    let approved = graph.nodes.iter().any(|candidate| {
        candidate.kind == "workflow"
            && candidate.name == node
            && reference(&candidate.config) == Some(request)
    });
    if !approved {
        return Ok(Err(refused(
            "child workflow reference is not declared by the parent graph",
        )));
    }
    Ok(Ok(digest))
}

type Pin = (String, Vec<u8>, Vec<u8>);

async fn bundle_pin(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    parent_digest: &[u8],
    name: &str,
    inline: bool,
) -> Result<Option<Result<Pin, String>>, sqlx::Error> {
    let root: Option<Uuid> = sqlx::query_scalar(
        "WITH RECURSIVE lineage AS (
             SELECT run_id,parent_run,0 AS depth FROM flow.run WHERE run_id=$1 AND project_id=$2
             UNION ALL
             SELECT p.run_id,p.parent_run,l.depth+1 FROM lineage l JOIN flow.run p ON p.run_id=l.parent_run
             WHERE p.project_id=$2 AND l.depth < $3
         ) SELECT b.run_id FROM lineage l JOIN flow.version_bundle b ON b.run_id=l.run_id
           WHERE b.project_id=$2 LIMIT 1",
    )
    .bind(run).bind(project)
    .bind(i32::try_from(MAX_NESTED_RUN_DEPTH).map_err(|_| invalid())?)
    .fetch_optional(pool).await?;
    let Some(root) = root else { return Ok(None) };
    let query = if inline {
        "SELECT g.source,g.body,g.digest FROM flow.version_inline d
         JOIN flow.graph g ON g.digest=d.child_digest
         WHERE d.run_id=$1 AND d.parent_digest=$2 AND d.source_digest=sha256(convert_to($3,'UTF8'))"
    } else {
        "SELECT g.source,g.body,g.digest FROM flow.version_dependency d
         JOIN flow.graph g ON g.digest=d.child_digest
         WHERE d.run_id=$1 AND d.parent_digest=$2 AND d.name=$3"
    };
    let pin = sqlx::query_as::<_, Pin>(query).bind(root).bind(parent_digest).bind(name).fetch_optional(pool).await?;
    Ok(Some(pin.ok_or_else(|| format!("frozen child workflow `{name}` is not declared"))))
}

async fn stored_pin(
    pool: &PgPool,
    project: &str,
    request: &str,
    named: bool,
) -> Result<Result<Option<Pin>, String>, sqlx::Error> {
    let hash = match request.strip_prefix("sha256:") {
        Some(hash) => hash,
        None => request,
    };
    let is_hash = hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !named && !is_hash {
        return Ok(Ok(None));
    }
    let query = if named {
        "SELECT g.source, g.body, g.digest FROM flow.run r JOIN flow.graph g ON g.digest=r.graph_digest
         WHERE r.start_key=$1 AND r.project_id=$2 AND r.engine_version=$3 AND r.parent_run IS NULL"
    } else {
        "SELECT g.source, g.body, g.digest FROM flow.graph g WHERE g.digest=decode($1, 'hex')
           AND EXISTS (SELECT 1 FROM flow.run r WHERE r.project_id=$2
                       AND r.engine_version=$3 AND r.graph_digest=g.digest)"
    };
    let pin = sqlx::query_as::<_, Pin>(query)
        .bind(if named { request } else { hash })
        .bind(project)
        .bind(ENGINE_VERSION)
        .fetch_optional(pool)
        .await?;
    match pin {
        Some(pin) => Ok(Ok(Some(pin))),
        None => Ok(Err(format!(
            "no stored workflow matches `{request}` in this project"
        ))),
    }
}

fn child_context(job: &mut Job) -> Result<Value, sqlx::Error> {
    if let Some(context) = job.config.get_mut("context") {
        return Ok(context.take());
    }
    let input = if let Some(input) = job.config.get_mut("input") {
        input.take()
    } else if job.inputs.len() == 1 {
        job.inputs.pop().ok_or_else(invalid)?
    } else {
        Value::Array(std::mem::take(&mut job.inputs))
    };
    Ok(Value::Object(serde_json::Map::from_iter([(
        "input".into(),
        input,
    )])))
}

async fn prepare(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    mut job: Job,
) -> Result<Prepared, sqlx::Error> {
    let Some(request) = reference(&job.config) else {
        return Ok(Err(refused(
            "workflow step needs exactly one of workflow, name or digest",
        )));
    };
    let digest = match approved_parent(pool, project, key, &job.node, request).await? {
        Ok(digest) => digest,
        Err(reason) => return Ok(Err(reason)),
    };
    let named = job.config.get("name").is_some();
    let inline = job.config.get("workflow").is_some();
    let frozen = if named || inline { bundle_pin(pool, project, key.run_id, &digest, request, inline).await? } else { None };
    let pin = match frozen {
        Some(Ok(pin)) => Some(pin),
        Some(Err(reason)) => return Ok(Err(reason)),
        None => match stored_pin(pool, project, request, named).await? {
            Ok(pin) => pin,
            Err(reason) => return Ok(Err(reason)),
        },
    };
    let inline = match job.config.get_mut("workflow").map(Value::take) {
        Some(Value::String(source)) => Some(source),
        _ => None,
    };
    let context = child_context(&mut job)?;
    let start = match (pin, inline) {
        (Some((source, stored, hash)), _) => pinned(source, stored, &hash, context, digest),
        (None, Some(source)) => compile(source, context, digest),
        (None, None) => Err(refused("workflow step has no workflow source")),
    };
    if let Ok(start) = &start {
        assert!(!start.digest.is_empty());
        assert!(!start.source.is_empty());
    }
    Ok(start)
}

async fn launch(
    pool: &PgPool,
    lease: &ShardLease,
    project: &str,
    key: StepKey,
    start: Start,
) -> Result<bool, sqlx::Error> {
    assert!(lease.lease_no >= 0);
    assert!(!lease.owner.is_empty());
    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        return Ok(false);
    }
    let pending = sqlx::query(
        "SELECT 1 FROM flow.run p JOIN flow.step s ON s.run_id=p.run_id AND s.execution=p.execution
         WHERE p.run_id=$1 AND p.execution=$2 AND s.firing=$3 AND s.attempt=$4
           AND p.project_id=$5 AND p.shard=$6 AND p.engine_version=$7 AND p.graph_digest=$8
           AND p.status IN ('running','waiting-budget') AND s.queue='wait' AND s.state='queued' AND s.signal IS NULL
           AND s.claimed_by IS NULL AND s.claim_until IS NULL AND s.local_lease IS NULL
           AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=s.run_id AND t.execution=s.execution
                           AND t.firing=s.firing AND t.attempt=s.attempt AND t.kind IN ('timeout','cancel_grace','stall','run_stall')
                           AND t.due_at<=clock_timestamp())
           AND NOT EXISTS (SELECT 1 FROM flow.inbox i WHERE i.run_id=p.run_id AND i.applied_at IS NULL
                           AND (i.dedupe_key LIKE 'external:control:%'
                                OR i.dedupe_key LIKE 'external:cancel:%'))
         FOR SHARE OF p,s",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(project)
    .bind(lease.shard)
    .bind(ENGINE_VERSION)
    .bind(&start.parent_digest)
    .fetch_optional(&mut *tx)
    .await?;
    if pending.is_none() || holds::held(&mut tx, key.run_id).await? {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO flow.graph (digest,source,body) VALUES ($1,$2,$3)
         ON CONFLICT (digest) DO NOTHING",
    )
    .bind(start.digest.as_slice())
    .bind(start.source)
    .bind(&start.graph)
    .execute(&mut *tx)
    .await?;
    let child = Uuid::new_v4();
    let inserted = sqlx::query(
        "WITH pinned AS (
             SELECT digest FROM flow.graph WHERE digest=$1 AND body=$2 FOR KEY SHARE
         ), created AS (
             INSERT INTO flow.run (run_id,shard,project_id,start_key,graph_digest,engine_version,parent_run)
             SELECT $3,$4,$5,$6,digest,$7,$8 FROM pinned
             ON CONFLICT (project_id,start_key) DO NOTHING RETURNING shard,run_id
         ), started AS (
             INSERT INTO flow.inbox (shard,run_id,dedupe_key,body)
             SELECT shard,run_id,'start',$9 FROM created RETURNING shard
         ) SELECT pg_notify('scarlett_flow',shard::text) FROM started",
    )
    .bind(start.digest.as_slice())
    .bind(&start.graph)
    .bind(child)
    .bind(lease.shard)
    .bind(project)
    .bind(format!("child:{}:{}:{}:{}", key.run_id, key.execution, key.firing, key.attempt))
    .bind(ENGINE_VERSION)
    .bind(key.run_id)
    .bind(start.body)
    .fetch_optional(&mut *tx)
    .await?;
    if inserted.is_none() || !shard::fence(&mut tx, lease).await? {
        return Ok(false);
    }
    tx.commit().await?;
    assert!(!child.is_nil());
    Ok(true)
}

fn completed(child: Uuid, status: &str, result: Option<&[u8]>) -> Outcome {
    let mut outcome = match status {
        "success" => Outcome::new(Status::Success, Value::Null),
        "failed" => failure("child_failed"),
        "cancelled" | "stalled" => failure("child_cancelled"),
        "halted" => failure("child_halted"),
        _ => return failure("child_conflict"),
    };
    let mut output = json!({"run_id": child, "status": status});
    if let Some(bytes) = result {
        let Some(value) = codec::unpack(bytes)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        else {
            return failure("invalid_child_result");
        };
        output["result"] = value;
    }
    outcome.output = Rc::new(output);
    outcome
}

async fn cascade(pool: &PgPool, lease: &ShardLease) -> Result<usize, sqlx::Error> {
    assert!(lease.lease_no >= 0);
    assert!(!lease.owner.is_empty());
    let mut count = 0;
    let mut cursor = None;
    let mut pages = 0usize;
    loop {
        pages += 1;
        assert!(pages <= MAX_PAGES, "cascade pagination did not terminate");
        let rows = sqlx::query(
            "SELECT c.run_id, c.execution, p.run_id AS parent, s.body, s.signal
         FROM flow.run c JOIN flow.run p ON p.run_id=c.parent_run AND p.project_id=c.project_id
         JOIN flow.shard h ON h.shard=p.shard AND h.engine_version=p.engine_version
         JOIN flow.step s ON s.run_id=p.run_id AND s.queue='wait'
           AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)
         WHERE h.shard=$1 AND h.lease_no=$2 AND h.lease_owner=$3 AND h.lease_until>clock_timestamp()
           AND h.engine_version=$4
           AND c.shard=h.shard AND c.engine_version=h.engine_version AND c.status IN ('running','waiting-budget')
           AND (s.state<>'queued' OR s.signal IS NOT NULL OR p.status<>'running' OR p.execution<>s.execution)
           AND ($5::uuid IS NULL OR c.run_id>$5)
           AND NOT EXISTS (
               SELECT 1 FROM flow.inbox i WHERE i.run_id=c.run_id
                 AND i.dedupe_key=concat('external:control:',c.execution,':parent-',p.run_id,'-',coalesce(s.signal,'kill'))
           )
           AND NOT (s.signal IS NULL AND EXISTS (
               SELECT 1 FROM flow.inbox i WHERE i.run_id=c.run_id
                 AND i.dedupe_key=concat('external:control:',c.execution,':parent-',p.run_id,'-cancel')
           ))
         ORDER BY c.run_id LIMIT $6",
        )
        .bind(lease.shard)
        .bind(lease.lease_no)
        .bind(&lease.owner)
        .bind(ENGINE_VERSION)
        .bind(cursor)
        .bind(page_limit())
        .fetch_all(pool)
        .await?;
        assert!(rows.len() <= PAGE);
        let more = rows.len() == PAGE;
        for row in rows {
            let child: Uuid = row.try_get("run_id")?;
            cursor = Some(child);
            if job(row.try_get("body")?)?.kind != "workflow" {
                continue;
            }
            let parent: Uuid = row.try_get("parent")?;
            let execution: i32 = row.try_get("execution")?;
            let (signal, event) = match row.try_get::<Option<&str>, _>("signal")? {
                Some("cancel") => ("cancel", Event::Cancel(Target::Root)),
                _ => ("kill", Event::Kill(Target::Root)),
            };
            let body = codec::pack(&serde_json::to_string(&event).map_err(|_| invalid())?)?;
            let mut tx = pool.begin().await?;
            if !shard::fence(&mut tx, lease).await? {
                return Ok(count);
            }
            let sent = sqlx::query(
                "WITH target AS (
                 SELECT c.shard,c.run_id FROM flow.run c
                 JOIN flow.run p ON p.run_id=c.parent_run AND p.project_id=c.project_id
                 JOIN flow.step s ON s.run_id=p.run_id AND s.queue='wait'
                   AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)
                 WHERE c.run_id=$1 AND c.execution=$2 AND p.run_id=$3 AND p.shard=$4 AND c.shard=p.shard
                   AND c.engine_version=$5 AND p.engine_version=$5 AND c.status IN ('running','waiting-budget')
                   AND (s.state<>'queued' OR s.signal IS NOT NULL OR p.status<>'running' OR p.execution<>s.execution)
                   AND coalesce(s.signal,'kill')=$6 FOR SHARE OF p,c,s
             ), sent AS (
                 INSERT INTO flow.inbox (shard,run_id,dedupe_key,body)
                 SELECT shard,run_id,$7,$8 FROM target ON CONFLICT (run_id,dedupe_key) DO NOTHING
                 RETURNING shard
             ) SELECT pg_notify('scarlett_flow',shard::text) FROM sent",
            )
            .bind(child)
            .bind(execution)
            .bind(parent)
            .bind(lease.shard)
            .bind(ENGINE_VERSION)
            .bind(signal)
            .bind(format!("external:control:{execution}:parent-{parent}-{signal}"))
            .bind(body)
            .fetch_optional(&mut *tx)
            .await?;
            if !shard::fence(&mut tx, lease).await? {
                return Ok(count);
            }
            tx.commit().await?;
            count += usize::from(sent.is_some());
        }
        assert!(count <= pages * PAGE);
        if !more {
            return Ok(count);
        }
    }
}

enum Resolved {
    Launched(bool),
    Done(Outcome),
}

async fn resolve(
    pool: &PgPool,
    lease: &ShardLease,
    project: &str,
    key: StepKey,
    job: Job,
    row: &sqlx::postgres::PgRow,
) -> Result<Resolved, sqlx::Error> {
    if let Some(child) = row.try_get::<Option<Uuid>, _>("child")? {
        let status: &str = row.try_get("status")?;
        return Ok(Resolved::Done(completed(child, status, row.try_get("result")?)));
    }
    match prepare(pool, project, key, job).await? {
        Ok(start) => Ok(Resolved::Launched(
            launch(pool, lease, project, key, start).await?,
        )),
        Err(reason) => {
            let mut refusal = failure("invalid_workflow");
            refusal.output = Rc::new(json!({"reason": reason}));
            Ok(Resolved::Done(refusal))
        }
    }
}

async fn page(
    pool: &PgPool,
    lease: &ShardLease,
    after: StepKey,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let rows = sqlx::query(
            "SELECT s.run_id,s.execution,s.firing,s.attempt,s.body,p.project_id,c.run_id AS child,
                    CASE WHEN c.parent_run=p.run_id AND c.shard=p.shard AND c.engine_version=p.engine_version
                         THEN c.status ELSE 'conflict' END AS status, c.result
             FROM flow.step s JOIN flow.run p ON p.run_id=s.run_id AND p.execution=s.execution
             JOIN flow.shard h ON h.shard=p.shard AND h.engine_version=p.engine_version
             LEFT JOIN flow.run c ON c.project_id=p.project_id
               AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)
             WHERE h.shard=$1 AND h.lease_no=$2 AND h.lease_owner=$3 AND h.lease_until>clock_timestamp()
               AND h.engine_version=$4 AND p.status IN ('running','waiting-budget')
               AND s.state='queued' AND s.queue='wait' AND s.signal IS NULL
               AND s.claimed_by IS NULL AND s.claim_until IS NULL AND s.local_lease IS NULL
               AND (c.status IS NULL OR c.status NOT IN ('running','waiting-budget')
                    OR c.parent_run IS DISTINCT FROM p.run_id
                    OR c.shard<>p.shard OR c.engine_version<>p.engine_version)
               AND (s.run_id,s.execution,s.firing,s.attempt)>($5,$6,$7,$8)
             ORDER BY s.run_id,s.execution,s.firing,s.attempt LIMIT $9",
        )
        .bind(lease.shard)
        .bind(lease.lease_no)
        .bind(&lease.owner)
        .bind(ENGINE_VERSION)
        .bind(after.run_id)
        .bind(after.execution)
        .bind(after.firing)
        .bind(after.attempt)
        .bind(page_limit())
        .fetch_all(pool)
        .await?;
    assert!(rows.len() <= PAGE);
    Ok(rows)
}

async fn settle(
    pool: &PgPool,
    lease: &ShardLease,
    row: &sqlx::postgres::PgRow,
    after: &mut StepKey,
) -> Result<usize, sqlx::Error> {
    *after = StepKey {
        run_id: row.try_get("run_id")?,
        execution: row.try_get("execution")?,
        firing: row.try_get("firing")?,
        attempt: row.try_get("attempt")?,
    };
    let key = *after;
    let job = job(row.try_get("body")?)?;
    if job.kind != "workflow" {
        return Ok(0);
    }
    let project: &str = row.try_get("project_id")?;
    let outcome = match resolve(pool, lease, project, key, job, row).await? {
        Resolved::Launched(started) => return Ok(usize::from(started)),
        Resolved::Done(outcome) => outcome,
    };
    let body = results::finish(key, outcome)?;
    Ok(usize::from(
        waits::child(pool, project, key, &body, lease).await?,
    ))
}

pub(super) async fn pump(pool: &PgPool, lease: &ShardLease) -> Result<usize, sqlx::Error> {
    assert!(lease.lease_no >= 0);
    assert!(!lease.owner.is_empty());
    let mut count = 0;
    let mut after = StepKey {
        run_id: Uuid::nil(),
        execution: -1,
        firing: -1,
        attempt: -1,
    };
    for _ in 0..MAX_PAGES {
        let rows = page(pool, lease, after).await?;
        let more = rows.len() == PAGE;
        for row in &rows {
            count += settle(pool, lease, row, &mut after).await?;
        }
        if !more {
            return Ok(count + cascade(pool, lease).await?);
        }
    }
    Err(sqlx::Error::Protocol(
        "pump pagination did not terminate".into(),
    ))
}
