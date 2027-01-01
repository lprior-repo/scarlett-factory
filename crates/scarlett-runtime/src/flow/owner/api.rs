use std::io::{self, Write};
use std::rc::Rc;

use futures_util::TryStreamExt;
use scarlett_flow::engine::{Admission, ErrorKind, Outcome, Status, Target};
use scarlett_flow::ids::FiringId;
use scarlett_flow::{CheckedGraph, Event, Out, Record, State, limits};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{ENGINE_VERSION, wire};
use crate::flow::steps::{self, results};
use crate::flow::store::{self, codec, types::StepKey};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned())
}

fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(super) fn definition(source: &str) -> Result<CheckedGraph, sqlx::Error> {
    if source.is_empty() || source.len() > limits::MAX_WORKFLOW_BYTES || source.contains('\0') {
        return Err(invalid("invalid flow definition"));
    }
    let checked =
        scarlett_flow::yaml::load(source).map_err(|_| invalid("invalid flow definition"))?;
    if checked
        .graph()
        .nodes
        .iter()
        .any(|node| !results::safe(&node.config))
    {
        return Err(invalid("unsafe flow configuration"));
    }
    Ok(checked)
}

struct Payload(Vec<u8>);

impl Write for Payload {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > limits::MAX_PAYLOAD_BYTES - self.0.len() {
            return Err(io::Error::other("flow event exceeds limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(event: &Event) -> Result<String, sqlx::Error> {
    let mut payload = Payload(Vec::new());
    serde_json::to_writer(&mut payload, event)
        .map_err(|_| invalid("invalid or oversize flow event"))?;
    String::from_utf8(payload.0).map_err(|_| invalid("invalid flow event"))
}

pub async fn install(pool: &PgPool) -> Result<Vec<i16>, sqlx::Error> {
    store::schema::install(pool).await?;
    steps::model::install(pool).await?;
    store::shard::provision(pool, ENGINE_VERSION).await
}

pub async fn start_yaml(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) || !results::safe(&context) {
        return Err(invalid("invalid flow start"));
    }
    let checked = definition(source)?;
    let context = checked.graph().merge_context(&context);
    let input = encode(&Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 0,
        max_executions: limits::MAX_EXECUTIONS as u32,
    })?;
    let graph = serde_json::to_vec(checked.graph()).map_err(|_| invalid("invalid flow graph"))?;
    if graph.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid("flow graph exceeds limit"));
    }
    store::runs::start_compiled(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
    )
    .await
}

async fn live_step(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    firing: i64,
) -> Result<Option<(StepKey, bool)>, sqlx::Error> {
    let step = sqlx::query_as::<_, (i32, i32, Option<Vec<u8>>)>(
        "SELECT s.execution, s.attempt, CASE WHEN s.queue = 'wait' THEN s.body END
         FROM flow.step s JOIN flow.run r USING (run_id, shard, execution)
         JOIN flow.shard h ON h.shard = r.shard AND h.engine_version = r.engine_version
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.engine_version = $3
           AND r.status = 'running' AND s.firing = $4 AND s.signal IS NULL
           AND s.state IN ('queued', 'running')",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .bind(firing)
    .fetch_optional(pool)
    .await?;
    let Some((execution, attempt, wait)) = step else {
        return Ok(None);
    };
    let ask = match wait {
        None => false,
        Some(bytes) => {
            let job = serde_json::from_str::<steps::Job>(&codec::unpack(&bytes)?)
                .map_err(|_| invalid("invalid wait step"))?;
            job.kind == "ask"
        }
    };
    Ok(Some((
        StepKey {
            run_id: run,
            execution,
            firing,
            attempt,
        },
        ask,
    )))
}

pub async fn answer(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    value: Value,
) -> Result<bool, sqlx::Error> {
    if !valid_name(project) || !results::safe(&value) {
        return Err(invalid("invalid flow answer"));
    }
    let (Ok(firing), Ok(attempt)) = (u32::try_from(key.firing), u32::try_from(key.attempt)) else {
        return Ok(false);
    };
    let body = encode(&Event::Finished {
        firing: FiringId::new(firing),
        attempt,
        outcome: Outcome::new(Status::Success, value),
    })?;
    if live_step(pool, project, key.run_id, key.firing).await? != Some((key, true)) {
        return Ok(false);
    }
    store::waits::answer(pool, project, key, &body).await
}

fn replay(checked: CheckedGraph, log: &[Record]) -> Result<State, sqlx::Error> {
    if log.len() > limits::MAX_LOG_RECORDS {
        return Err(invalid("flow history exceeds limit"));
    }
    let state = scarlett_flow::replay(checked, log).map_err(|_| invalid("flow replay rejected"))?;
    if state.record_count() != log.len() || state.unverified().next().is_some() {
        return Err(invalid("incomplete flow history"));
    }
    Ok(state)
}

async fn decision_state(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Option<(i32, i64, State)>, sqlx::Error> {
    let Some(history) = read_log(pool, project, run, None, true).await? else {
        return Ok(None);
    };
    let state = replay(history.graph, &history.records)?;
    Ok(Some((
        history.execution,
        history.records.len() as i64,
        state,
    )))
}

pub(super) struct ExecutionLog {
    pub graph: CheckedGraph,
    pub execution: i32,
    pub records: Vec<Record>,
    pub status: Option<String>,
}

pub(super) async fn read_log(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    requested: Option<i32>,
    running_only: bool,
) -> Result<Option<ExecutionLog>, sqlx::Error> {
    let Some((graph, current, mut length, mut bytes, status)) =
        sqlx::query_as::<_, (Vec<u8>, i32, i64, i64, String)>(
            "SELECT g.body, r.execution, r.next_seq, r.log_bytes, r.status
         FROM flow.run r
         JOIN flow.graph g ON g.digest = r.graph_digest AND sha256(g.body) = g.digest
         JOIN flow.shard s ON r.shard = s.shard AND s.engine_version = r.engine_version
         WHERE r.run_id = $1 AND r.project_id = $2 AND r.engine_version = $3
           AND (NOT $4 OR r.status = 'running') AND r.status <> 'halted'
           AND octet_length(g.body) <= $5 AND r.execution BETWEEN 0 AND $6",
        )
        .bind(run)
        .bind(project)
        .bind(ENGINE_VERSION)
        .bind(running_only)
        .bind(limits::MAX_WORKFLOW_BYTES as i32)
        .bind(limits::MAX_EXECUTIONS as i32 - 1)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let execution = requested.unwrap_or(current);
    if !(0..=current).contains(&execution) {
        return Ok(None);
    }
    if execution != current {
        (length, bytes) = sqlx::query_as(
            "SELECT sum(t.count)::bigint, sum(octet_length(t.body))::bigint
             FROM flow.record t JOIN flow.run r USING (run_id)
             WHERE r.run_id=$1 AND r.project_id=$2 AND t.execution=$3 AND t.execution<r.execution
             GROUP BY t.execution",
        )
        .bind(run)
        .bind(project)
        .bind(execution)
        .fetch_one(pool)
        .await?;
    }
    if !(0..=limits::MAX_LOG_RECORDS as i64).contains(&length)
        || !(0..=limits::MAX_LOG_BYTES as i64).contains(&bytes)
    {
        return Err(invalid("invalid flow history bounds"));
    }
    let checked = scarlett_flow::check(
        serde_json::from_slice(&graph).map_err(|_| invalid("invalid flow graph"))?,
    )
    .map_err(|_| invalid("invalid flow graph"))?;
    let mut frames = sqlx::query_as::<_, (i64, i32, Option<Vec<u8>>)>(
        "SELECT t.first_seq, t.count,
                CASE WHEN sum(octet_length(t.body)) OVER (ORDER BY t.first_seq) <= $3 THEN t.body END
         FROM flow.record t JOIN flow.run r USING (run_id)
         WHERE t.run_id = $1 AND t.execution = $2 AND (t.first_seq < $4 OR $6) AND r.project_id = $5
         ORDER BY t.first_seq LIMIT $4 + 1",
    )
    .bind(run)
    .bind(execution)
    .bind(bytes)
    .bind(length)
    .bind(project)
    .bind(execution != current || status != "running")
    .fetch(pool);
    let mut log = Vec::with_capacity(length as usize);
    let mut total = 0;
    while let Some((seq, count, frame)) = frames.try_next().await? {
        let frame = frame.ok_or_else(|| invalid("invalid flow history size"))?;
        total += frame.len();
        let records = codec::decode(&frame)?;
        if seq != log.len() as i64
            || records.len() != count as usize
            || seq + i64::from(count) > length
        {
            return Err(invalid("invalid flow history sequence"));
        }
        for record in records {
            log.push(wire::decode(&record)?);
        }
    }
    if log.len() != length as usize || total != bytes as usize {
        return Err(invalid("incomplete flow history"));
    }
    if let Some(first) = log.first()
        && !matches!(first, Record::Host(Event::Started { execution: id, .. } | Event::StartedWithCounts { execution: id, .. }) if *id == execution as u32)
    {
        return Err(invalid("invalid flow execution"));
    }
    Ok(Some(ExecutionLog {
        graph: checked,
        records: log,
        execution,
        status: (execution == current).then_some(status),
    }))
}

fn pending(state: State, event: &Event) -> bool {
    match event {
        Event::Admitted {
            firing, decision, ..
        } => {
            if !state.awaits_decision(event) {
                return false;
            }
            match decision {
                Admission::Admit => firing.is_none_or(|id| {
                    state.attempt(id).is_some_and(|(node, _)| {
                        matches!(
                            state.live().graph().nodes[node.as_usize()].kind.as_str(),
                            "noop" | "ask" | "process" | "judge" | "workflow"
                        )
                    })
                }),
                Admission::Block(reason) => !reason.trim().is_empty(),
                Admission::Skip(_) => false,
            }
        }
        Event::Routed { .. } => {
            if !state.awaits_decision(event) {
                return false;
            }
            let (_, out) = scarlett_flow::apply(state, event.to_owned(), Out::default());
            !out.records.iter().any(|record| {
                matches!(
                    record,
                    Record::Host(Event::RejectedPayload)
                        | Record::Error(
                            ErrorKind::InvalidRouting
                                | ErrorKind::UnknownDecision
                                | ErrorKind::WrongAttempt
                                | ErrorKind::RestartLimit
                        )
                )
            })
        }
        Event::Cancel(Target::Group(_)) | Event::Kill(Target::Group(_)) => true,
        Event::Cancel(Target::Fan(node)) | Event::Kill(Target::Fan(node)) => state
            .live()
            .graph()
            .nodes
            .get(node.as_usize())
            .is_some_and(|target| target.fanout.is_some()),
        _ => false,
    }
}

async fn already_queued(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i32,
    event: &Event,
) -> Result<bool, sqlx::Error> {
    let mut bodies = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT i.body FROM flow.inbox i JOIN flow.run r USING (run_id)
         WHERE i.run_id = $1 AND i.applied_at IS NULL AND i.dedupe_key LIKE $2 AND r.project_id = $3",
    )
    .bind(run)
    .bind(format!("external:control:{execution}:%"))
    .bind(project)
    .fetch(&mut **tx);
    while let Some(body) = bodies.try_next().await? {
        let queued = serde_json::from_str::<Event>(&codec::unpack(&body)?)
            .map_err(|_| invalid("invalid queued control"))?;
        let same = match (&queued, event) {
            (
                Event::Admitted {
                    firing: a,
                    attempt: x,
                    ..
                },
                Event::Admitted {
                    firing: b,
                    attempt: y,
                    ..
                },
            ) => a == b && x == y,
            (
                Event::Routed {
                    firing: a,
                    attempt: x,
                    ..
                },
                Event::Routed {
                    firing: b,
                    attempt: y,
                    ..
                },
            ) => a == b && x == y,
            _ => false,
        };
        if same {
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn recheck(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    request_id: &str,
) -> Result<bool, sqlx::Error> {
    if !valid_name(project) || !valid_name(request_id) {
        return Err(invalid("invalid review identity"));
    }
    let (Ok(firing), Ok(attempt)) = (u32::try_from(key.firing), u32::try_from(key.attempt)) else {
        return Ok(false);
    };
    let firing = FiringId::new(firing);
    let Some((execution, seq, state)) = decision_state(pool, project, key.run_id).await? else {
        return Ok(false);
    };
    if execution != key.execution
        || !state.awaits_decision(&Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        })
    {
        return Ok(false);
    }
    let label = format!("external:recheck:{execution}:{request_id}");
    let body =
        serde_json::to_string(&(firing, attempt)).map_err(|_| invalid("invalid review key"))?;
    let sent = sqlx::query(
        "WITH live AS (
            SELECT shard,run_id FROM flow.run
            WHERE project_id=$1 AND run_id=$2 AND execution=$3 AND next_seq=$4
              AND status='running' AND engine_version=$5 FOR SHARE
         ), sent AS (
            INSERT INTO flow.inbox(shard,run_id,dedupe_key,body)
            SELECT shard,run_id,$6,$7 FROM live ON CONFLICT (run_id,dedupe_key) DO NOTHING
            RETURNING shard
         ) SELECT pg_notify('scarlett_flow',shard::text) FROM sent",
    )
    .bind(project)
    .bind(key.run_id)
    .bind(execution)
    .bind(seq)
    .bind(ENGINE_VERSION)
    .bind(label)
    .bind(codec::pack(&body)?)
    .fetch_optional(pool)
    .await?;
    Ok(sent.is_some())
}

pub async fn decide(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: i32,
    request_id: &str,
    event: &Event,
) -> Result<bool, sqlx::Error> {
    if !matches!(event, Event::Admitted { .. } | Event::Routed { .. }) {
        return Err(invalid("not a policy decision"));
    }
    submit(pool, project, run, Some(execution), request_id, event).await
}

pub async fn control(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    request_id: &str,
    event: &Event,
) -> Result<bool, sqlx::Error> {
    if matches!(event, Event::Admitted { .. } | Event::Routed { .. }) {
        return Err(invalid("policy decisions require an execution"));
    }
    submit(pool, project, run, None, request_id, event).await
}

async fn submit(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    expected_execution: Option<i32>,
    request_id: &str,
    event: &Event,
) -> Result<bool, sqlx::Error> {
    if !valid_name(project) || !valid_name(request_id) {
        return Err(invalid("invalid control identity"));
    }
    let check_text = match event {
        Event::Deliver { value, .. } => {
            if !results::safe(value) {
                return Err(invalid("unsafe flow delivery"));
            }
            false
        }
        Event::Cancel(Target::Group(_))
        | Event::Kill(Target::Group(_))
        | Event::Routed { .. }
        | Event::Admitted {
            decision: Admission::Block(_),
            ..
        } => true,
        Event::Cancel(_)
        | Event::Kill(_)
        | Event::Admitted {
            decision: Admission::Admit,
            ..
        } => false,
        _ => return Err(invalid("unauthorized flow control")),
    };
    let body = encode(event)?;
    if check_text
        && !results::safe(
            &serde_json::from_str(&body).map_err(|_| invalid("invalid flow control"))?,
        )
    {
        return Err(invalid("unsafe flow control"));
    }
    if let Event::Deliver { firing, value } = event {
        let Some((key, ask)) = live_step(pool, project, run, i64::from(firing.get())).await? else {
            return Ok(false);
        };
        if ask {
            if body.len() + 256 > limits::MAX_PAYLOAD_BYTES {
                encode(&Event::Finished {
                    firing: *firing,
                    attempt: key.attempt as u32,
                    outcome: Outcome::new(Status::Success, value.to_owned()),
                })?;
            }
            return store::waits::deliver(pool, project, key, request_id, &body).await;
        }
        return Ok(false);
    }
    let checked_at = match event {
        Event::Cancel(Target::Root) | Event::Kill(Target::Root) => None,
        _ => {
            let Some((execution, seq, state)) = decision_state(pool, project, run).await? else {
                return Ok(false);
            };
            if expected_execution.is_some_and(|expected| expected != execution)
                || !pending(state, event)
            {
                return Ok(false);
            }
            Some((execution, seq))
        }
    };
    let mut tx = pool.begin().await?;
    let Some((execution, seq)) = sqlx::query_as::<_, (i32, i64)>(
        "SELECT r.execution, r.next_seq FROM flow.run r JOIN flow.shard s ON s.shard = r.shard
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.status = 'running'
           AND r.engine_version = $3 AND s.engine_version = $3 FOR NO KEY UPDATE OF r",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    if checked_at.is_some_and(|position| position != (execution, seq))
        || (matches!(event, Event::Admitted { .. } | Event::Routed { .. })
            && already_queued(&mut tx, project, run, execution, event).await?)
    {
        return Ok(false);
    }
    let inserted = sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, $4, $5 FROM flow.run
         WHERE run_id = $1 AND project_id = $2 AND execution = $3 AND status = 'running'
         ON CONFLICT (run_id, dedupe_key) DO NOTHING",
    )
    .bind(run)
    .bind(project)
    .bind(execution)
    .bind(format!("external:control:{execution}:{request_id}"))
    .bind(codec::pack(&body)?)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if inserted {
        sqlx::query("SELECT pg_notify('scarlett_flow', $1)")
            .bind(run.to_string())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(inserted)
}

pub async fn shadow(source: &str, log: &[Record]) -> Result<State, sqlx::Error> {
    replay(definition(source)?, log)
}
