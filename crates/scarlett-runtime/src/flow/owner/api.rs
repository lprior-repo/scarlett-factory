mod answer;
mod audit;
mod calculation;
mod control;
mod diagnostic;
mod fence;
mod hold;
mod restart;
mod signal;
mod submission;
mod suspend;

pub use super::visualization::preview_with_diagnostics;
pub use answer::{answer_execution, answer_execution_in};
pub use audit::record_intervention;
pub use calculation::PreparedCalculation;
pub use control::{
    ControlQuestion, ControlSnapshot, control_snapshot, control_snapshot_in, request_control_in,
};
pub use diagnostic::SourceDiagnostic;
pub use hold::{
    Discarded, HoldChange, HoldReason, deny_api, discard, discard_api, hold, holds, release,
    set_execution_paused,
};
pub use restart::{Restarted, Stop, restart};
pub use signal::{
    MAX_PENDING_INTERRUPTS, PendingInterrupt, SignalKind, SignalMode, SignalOutcome, SignalRequest,
    ack_finished_interrupts, apply_interrupt, apply_interrupt_in, pending_interrupts, request_signal,
    request_signal_in,
};
pub use suspend::{
    Listing, Resumed, Suspension, resume, resume_only, suspension_listing, suspensions,
};

use submission::{Submission, persist_submission, persist_submission_in};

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
    assert!(!message.is_empty());
    assert!(message.len() <= 256);
    sqlx::Error::Protocol(message.to_owned())
}

fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn integer<T>(value: impl TryInto<T>) -> Result<T, sqlx::Error> {
    value
        .try_into()
        .map_err(|_| invalid("invalid integer width"))
}

fn max_execution_i32() -> Result<i32, sqlx::Error> {
    let converted = integer::<i32>(limits::MAX_EXECUTIONS)?;
    assert!(converted > 0);
    Ok(converted)
}

fn max_workflow_bytes_i32() -> Result<i32, sqlx::Error> {
    let converted = integer::<i32>(limits::MAX_WORKFLOW_BYTES)?;
    assert!(converted > 0);
    Ok(converted)
}

fn max_log_records_i64() -> Result<i64, sqlx::Error> {
    let converted = integer::<i64>(limits::MAX_LOG_RECORDS)?;
    assert!(converted >= 0);
    Ok(converted)
}

fn max_log_bytes_i64() -> Result<i64, sqlx::Error> {
    let converted = integer::<i64>(limits::MAX_LOG_BYTES)?;
    assert!(converted >= 0);
    Ok(converted)
}

fn max_executions_u32() -> Result<u32, sqlx::Error> {
    let converted = integer::<u32>(limits::MAX_EXECUTIONS)?;
    assert!(converted > 0);
    Ok(converted)
}

pub fn definition(source: &str) -> Result<CheckedGraph, sqlx::Error> {
    checked_definition(source).map_err(|error| invalid(error.definition_message()))
}

/// Single compile entry for source diagnostics: one `yaml::load` pass.
/// Browser rendering uses `SourceDiagnostic::browser_message`; internal
/// callers keep the location-free `definition_message` via `definition`.
pub(super) fn checked_definition(source: &str) -> Result<CheckedGraph, SourceDiagnostic> {
    if source.is_empty() || source.len() > limits::MAX_WORKFLOW_BYTES || source.contains('\0') {
        return Err(SourceDiagnostic::new("invalid flow definition"));
    }
    let checked = scarlett_flow::yaml::load(source)
        .map_err(|error| SourceDiagnostic::yaml(&error.message, error.line, error.column))?;
    if checked.graph().nodes.len() > limits::MAX_GRAPH_NODES {
        return Err(SourceDiagnostic::new("invalid node count"));
    }
    for node in &checked.graph().nodes {
        if node.name.len() > 256 {
            return Err(SourceDiagnostic::new("node name exceeds limit"));
        }
        if node.kind.len() > 64 || steps::repeat(&node.kind).is_err() {
            return Err(SourceDiagnostic::new("unknown step kind"));
        }
        if !results::safe(&node.config) {
            return Err(SourceDiagnostic::new("unsafe flow configuration"));
        }
        if node.kind == "model"
            && let Some(schema) = node.config.get("output_schema")
            && jsonschema::validator_for(schema).is_err()
        {
            return Err(SourceDiagnostic::new("invalid model output schema"));
        }
    }
    Ok(checked)
}

struct Payload(Vec<u8>);

impl Write for Payload {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let current_len = self.0.len();
        assert!(current_len <= limits::MAX_PAYLOAD_BYTES);
        if bytes.len() > limits::MAX_PAYLOAD_BYTES - current_len {
            return Err(io::Error::other("flow event exceeds limit"));
        }
        self.0.extend_from_slice(bytes);
        assert!(self.0.len() <= limits::MAX_PAYLOAD_BYTES);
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
    let bytes = payload.0;
    assert!(bytes.len() <= limits::MAX_PAYLOAD_BYTES);
    String::from_utf8(bytes).map_err(|_| invalid("invalid flow event"))
}

pub async fn install(pool: &PgPool) -> Result<Vec<i16>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    store::schema::install_in(&mut tx).await?;
    super::receipt_schema::install_in(&mut tx).await?;
    tx.commit().await?;
    let shards = store::shard::provision(pool, ENGINE_VERSION).await?;
    assert!(shards.len() <= 64);
    assert!(shards.iter().all(|shard| *shard >= 0));
    Ok(shards)
}

const REQUIRED_TABLES: [&str; 19] = [
    "graph",
    "run",
    "record",
    "snapshot",
    "inbox",
    "step",
    "timer",
    "machine",
    "scope",
    "budget",
    "awakeables",
    "promises",
    "model_receipt",
    "model_session",
    "model_turn",
    "model_turn_steer",
    "effect_receipt",
    "rejection",
    "rejection_overflow",
];

pub async fn missing_tables(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT t.name FROM unnest($1::text[]) WITH ORDINALITY AS t(name, n)
         WHERE to_regclass('flow.' || t.name) IS NULL ORDER BY t.n",
    )
    .bind(REQUIRED_TABLES.as_slice())
    .fetch_all(pool)
    .await
}

pub async fn start_yaml(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) {
        return Err(invalid("invalid flow start"));
    }
    if let Some(run) = replay_yaml(pool, project, key, source, &context, None).await? {
        return Ok(run);
    }
    let (graph, input) = prepare_start(source, context)?;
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

pub async fn start_calculation(
    pool: &PgPool,
    project: &str,
    key: &str,
    prepared: PreparedCalculation,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) {
        return Err(invalid("invalid flow start"));
    }
    store::runs::start_compiled(
        pool,
        project,
        key,
        &prepared.source,
        &prepared.graph,
        ENGINE_VERSION,
        &prepared.input,
        None,
    )
    .await
}

pub async fn start_yaml_with_id(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    parent: Option<Uuid>,
    requested: Option<store::runs::Requested>,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) {
        return Err(invalid("invalid flow start"));
    }
    if let Some(run) = replay_yaml(pool, project, key, source, &context, parent).await? {
        return Ok(run);
    }
    let (graph, input) = prepare_start(source, context)?;
    store::runs::start_compiled_with_id(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        parent,
        requested,
    )
    .await
}

fn prepare_yaml(
    project: &str,
    key: &str,
    source: &str,
    context: Value,
) -> Result<(Vec<u8>, String), store::runs::StartError> {
    use store::runs::StartError;
    if !valid_name(project) || !valid_name(key) {
        return Err(StartError::InvalidArguments);
    }
    if !results::safe(&context) {
        return Err(StartError::Context(std::borrow::Cow::Borrowed(
            "invalid flow start",
        )));
    }
    let checked = checked_definition(source)
        .map_err(|error| StartError::Source(error.definition_message()))?;
    let context = scarlett_flow::yaml::inputs::resolve(checked.graph(), context)
        .map_err(|message| StartError::Context(message.into()))?;
    let max_executions = max_executions_u32().map_err(|_| StartError::ContextTooLarge)?;
    assert!(max_executions > 0);
    let input = encode(&Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 0,
        max_executions,
    })
    .map_err(|_| StartError::ContextTooLarge)?;
    assert!(input.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(input.len() > 0);
    let mut graph = Vec::new();
    serde_json::to_writer(&mut graph, checked.graph())
        .map_err(|_| StartError::Source("invalid flow graph"))?;
    if graph.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(StartError::Source("flow graph exceeds limit"));
    }
    assert!(graph.len() <= limits::MAX_WORKFLOW_BYTES);
    assert!(graph.len() > 0);
    Ok((graph, input))
}

pub async fn begin_yaml(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    requested: Option<store::runs::Requested>,
) -> Result<store::runs::Begun, store::runs::StartError> {
    if !valid_name(project) || !valid_name(key) {
        return Err(store::runs::StartError::InvalidArguments);
    }
    if let Some(run) = replay_yaml(pool, project, key, source, &context, None).await? {
        return Ok(store::runs::Begun::Replayed(run));
    }
    let (graph, input) = prepare_yaml(project, key, source, context)?;
    store::runs::begin_compiled(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
        requested,
    )
    .await
}

pub async fn begin_yaml_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    requested: Option<store::runs::Requested>,
) -> Result<store::runs::Accepted, store::runs::StartError> {
    let (graph, input) = prepare_yaml(project, key, source, context)?;
    store::runs::begin_compiled_in(
        tx,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
        requested,
    )
    .await
}

pub async fn begin_yaml_with_id(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    requested: store::runs::Requested,
) -> Result<store::runs::Begun, store::runs::StartError> {
    if !valid_name(project) || !valid_name(key) {
        return Err(store::runs::StartError::InvalidArguments);
    }
    if let Some(run) = replay_yaml(pool, project, key, source, &context, None).await? {
        return Ok(store::runs::Begun::Replayed(run));
    }
    let (graph, input) = prepare_yaml(project, key, source, context)?;
    store::runs::begin_compiled_with_id(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
        Some(requested),
    )
    .await
}

async fn replay_yaml(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: &Value,
    parent: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    use sha2::{Digest, Sha256};
    use sqlx::Row;
    let Some(row) = sqlx::query(
        "SELECT r.run_id, r.engine_version, r.parent_run, g.source, g.body, i.body AS input \
         FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest \
         LEFT JOIN flow.inbox i ON i.run_id = r.run_id AND i.dedupe_key = 'start' \
         WHERE r.project_id = $1 AND r.start_key = $2",
    ).bind(project).bind(key).fetch_optional(pool).await? else { return Ok(None); };
    let stored_source: &str = row.try_get("source")?;
    if Sha256::digest(stored_source.as_bytes()) != Sha256::digest(source.as_bytes())
        || row.try_get::<i32, _>("engine_version")? != ENGINE_VERSION
        || row.try_get::<Option<Uuid>, _>("parent_run")? != parent
        || !results::safe(context)
    {
        return Err(invalid("start conflict"));
    }
    let graph: scarlett_flow::graph::Graph = serde_json::from_slice(row.try_get("body")?)
        .map_err(|_| invalid("invalid stored flow graph"))?;
    let resolved = scarlett_flow::yaml::inputs::resolve(&graph, context.clone())
        .map_err(|message| invalid(&message))?;
    let body = row.try_get::<Option<&[u8]>, _>("input")?.ok_or_else(|| invalid("start conflict"))?;
    let stored: Event = serde_json::from_str(&codec::unpack(body)?)
        .map_err(|_| invalid("invalid stored flow input"))?;
    if !stored.start_view().is_some_and(|(execution, input)| execution == 0 && **input == resolved) {
        return Err(invalid("start conflict"));
    }
    Ok(Some(row.try_get("run_id")?))
}

fn prepare_start(source: &str, context: Value) -> Result<(Vec<u8>, String), sqlx::Error> {
    if !results::safe(&context) {
        return Err(invalid("invalid flow start"));
    }
    let checked = definition(source)?;
    let context = scarlett_flow::yaml::inputs::resolve(checked.graph(), context)
        .map_err(|message| invalid(&message))?;
    encode_start(checked, context)
}

fn encode_start(checked: CheckedGraph, context: Value) -> Result<(Vec<u8>, String), sqlx::Error> {
    let max_executions = max_executions_u32()?;
    assert!(max_executions > 0);
    let input = encode(&Event::started(
        scarlett_flow::Rules::newest(),
        Rc::new(context),
        None,
        0,
        max_executions,
    ))?;
    assert!(input.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(input.len() > 0);
    let graph = serde_json::to_vec(checked.graph()).map_err(|_| invalid("invalid flow graph"))?;
    if graph.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid("flow graph exceeds limit"));
    }
    assert!(graph.len() <= limits::MAX_WORKFLOW_BYTES);
    assert!(graph.len() > 0);
    Ok((graph, input))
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
           AND r.status IN ('running','waiting-budget') AND s.firing = $4 AND s.signal IS NULL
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
    assert!(execution < i32::MAX);
    assert!(attempt < i32::MAX);
    let ask = match wait {
        None => false,
        Some(bytes) => {
            let job = serde_json::from_str::<steps::Job>(&codec::unpack(&bytes)?)
                .map_err(|_| invalid("invalid wait step"))?;
            assert!(job.kind.len() <= 256);
            assert!(job.kind.len() > 0);
            job.kind == "ask"
        }
    };
    assert!(execution < i32::MAX);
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
    let body = answer::encode_answer(project, key, value)?;
    assert!(body.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(body.len() > 0);
    let live = live_step(pool, project, key.run_id, key.firing).await?;
    if live != Some((key, true)) {
        return Ok(false);
    }
    assert!(live == Some((key, true)));
    store::waits::answer(pool, project, key, &body).await
}

pub(super) fn replay(checked: CheckedGraph, log: &[Record]) -> Result<State, sqlx::Error> {
    if log.len() > limits::MAX_LOG_RECORDS {
        return Err(invalid("flow history exceeds limit"));
    }
    let log_len = log.len();
    assert!(log_len <= limits::MAX_LOG_RECORDS);
    let state = scarlett_flow::replay(checked, log).map_err(|_| invalid("flow replay rejected"))?;
    if state.record_count() != log_len || state.unverified().next().is_some() {
        return Err(invalid("incomplete flow history"));
    }
    assert!(state.record_count() == log_len);
    assert!(state.unverified().next().is_none());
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
    let records_len = history.records.len();
    assert!(records_len <= limits::MAX_LOG_RECORDS);
    assert!(history.execution >= 0);
    let state = replay(history.graph, &history.records)?;
    assert!(state.record_count() == records_len);
    assert!(state.unverified().next().is_none());
    let seq = integer::<i64>(records_len)?;
    assert!(seq >= 0);
    Ok(Some((history.execution, seq, state)))
}

pub(super) struct ExecutionLog {
    pub graph: CheckedGraph,
    pub execution: i32,
    pub records: Vec<Record>,
    pub status: Option<String>,
}

fn check_frame(
    seq: i64,
    count: i32,
    decoded: usize,
    logged: usize,
    length: i64,
) -> Result<(), sqlx::Error> {
    let aligned = integer::<usize>(seq)? == logged;
    let complete = decoded == integer::<usize>(count)?;
    if aligned && complete && seq + i64::from(count) <= length {
        Ok(())
    } else {
        Err(invalid("incomplete flow history"))
    }
}

fn check_totals(logged: usize, length: i64, total: usize, bytes: i64) -> Result<(), sqlx::Error> {
    let records = usize::try_from(length).map_err(|_| invalid("incomplete flow history"))?;
    let size = usize::try_from(bytes).map_err(|_| invalid("incomplete flow history"))?;
    if logged == records && total == size {
        Ok(())
    } else {
        Err(invalid("incomplete flow history"))
    }
}

fn check_first_record(log: &[Record], execution: i32) -> Result<(), sqlx::Error> {
    if !log.is_empty() {
        let Some(Record::Host(event)) = log.first() else {
            return Err(invalid("invalid flow execution"));
        };
        let execution_id = match event {
            Event::Started { execution, .. } | Event::StartedUnder { execution, .. } => *execution,
            Event::StartedWithCounts { execution, .. } => *execution,
            _ => return Err(invalid("invalid flow execution")),
        };
        let execution_u32 = integer::<u32>(execution)?;
        if execution_id != execution_u32 {
            return Err(invalid("invalid flow execution"));
        }
    }
    Ok(())
}

type Frames<'a> =
    futures_util::stream::BoxStream<'a, Result<(i64, i32, Option<Vec<u8>>), sqlx::Error>>;

async fn collect_log(
    frames: &mut Frames<'_>,
    length: i64,
    bytes: i64,
) -> Result<Vec<Record>, sqlx::Error> {
    let mut stored = Vec::with_capacity(
        usize::try_from(length).map_err(|_| invalid("invalid flow history bounds"))?,
    );
    let mut total = 0;
    for _ in 0..limits::MAX_LOG_RECORDS {
        let Some((seq, count, frame)) = frames.try_next().await? else {
            break;
        };
        let frame = frame.ok_or_else(|| invalid("invalid flow history size"))?;
        total += frame.len();
        let records = codec::decode(&frame)?;
        check_frame(seq, count, records.len(), stored.len(), length)?;
        stored.extend(records);
    }
    check_totals(stored.len(), length, total, bytes)?;
    stored.iter().map(wire::decode).collect()
}

async fn past_totals(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: i32,
) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64)>(
        "SELECT sum(t.count)::bigint, sum(octet_length(t.body))::bigint
             FROM flow.record t JOIN flow.run r USING (run_id)
             WHERE r.run_id=$1 AND r.project_id=$2 AND t.execution=$3 AND t.execution<r.execution
             GROUP BY t.execution",
    )
    .bind(run)
    .bind(project)
    .bind(execution)
    .fetch_one(pool)
    .await
}

type LogHeader = (Vec<u8>, i32, i64, i64, String);

async fn log_header(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    running_only: bool,
) -> Result<Option<LogHeader>, sqlx::Error> {
    let max_workflow_bytes = max_workflow_bytes_i32()?;
    let max_execution = max_execution_i32()?;
    sqlx::query_as::<_, (Vec<u8>, i32, i64, i64, String)>(
        "SELECT g.body, r.execution, r.next_seq, r.log_bytes, r.status
         FROM flow.run r
         JOIN flow.graph g ON g.digest = r.graph_digest AND sha256(g.body) = g.digest
         JOIN flow.shard s ON r.shard = s.shard AND s.engine_version = r.engine_version
         WHERE r.run_id = $1 AND r.project_id = $2 AND r.engine_version = $3
           AND (NOT $4 OR r.status IN ('running','waiting-budget')) AND r.status <> 'halted'
           AND octet_length(g.body) <= $5 AND r.execution BETWEEN 0 AND $6",
    )
    .bind(run)
    .bind(project)
    .bind(ENGINE_VERSION)
    .bind(running_only)
    .bind(max_workflow_bytes)
    .bind(max_execution - 1)
    .fetch_optional(pool)
    .await
}

pub(super) async fn read_log(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    requested: Option<i32>,
    running_only: bool,
) -> Result<Option<ExecutionLog>, sqlx::Error> {
    let max_execution = max_execution_i32()?;
    let Some((graph, current, mut length, mut bytes, status)) =
        log_header(pool, project, run, running_only).await?
    else {
        return Ok(None);
    };
    assert!(current >= 0);
    assert!(current <= max_execution);
    let execution = match requested {
        Some(execution) => execution,
        None => current,
    };
    if !(0..=current).contains(&execution) {
        return Ok(None);
    }
    if execution != current {
        (length, bytes) = past_totals(pool, project, run, execution).await?;
    }
    let max_records = max_log_records_i64()?;
    let max_bytes = max_log_bytes_i64()?;
    if !(0..=max_records).contains(&length) || !(0..=max_bytes).contains(&bytes) {
        return Err(invalid("invalid flow history bounds"));
    }
    assert!(length >= 0);
    assert!(bytes >= 0);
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
    let log = collect_log(&mut frames, length, bytes).await?;
    check_first_record(&log, execution)?;
    let checked = scarlett_flow::check(
        serde_json::from_slice(&graph).map_err(|_| invalid("invalid flow graph"))?,
    )
    .map_err(|_| invalid("invalid flow graph"))?;
    Ok(Some(ExecutionLog {
        graph: checked,
        records: log,
        execution,
        status: (execution == current).then_some(status),
    }))
}

fn node_is_decision_kind(state: &State, firing: FiringId) -> bool {
    let Some((node, _)) = state.attempt(firing) else {
        return false;
    };
    let nodes = &state.live().graph().nodes;
    let nodes_len = nodes.len();
    assert!(nodes_len <= limits::MAX_GRAPH_NODES);
    let node_index = node.as_usize();
    let Some(node) = nodes.get(node_index) else {
        return false;
    };
    assert!(node_index < nodes_len);
    assert!(node.kind.len() <= 256);
    matches!(
        node.kind.as_str(),
        "noop" | "ask" | "process" | "judge" | "workflow"
    )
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
                Admission::Admit => firing.is_none_or(|id| node_is_decision_kind(&state, id)),
                Admission::Block(reason) => !reason.trim().is_empty(),
                Admission::Skip(_) => false,
            }
        }
        Event::Routed { .. } => {
            if !state.awaits_decision(event) {
                return false;
            }
            let (_, out) = scarlett_flow::apply(state, event.to_owned(), Out::default());
            assert!(out.records.len() <= limits::MAX_LOG_RECORDS);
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
        Event::Cancel(Target::Fan(node)) | Event::Kill(Target::Fan(node)) => {
            let nodes = &state.live().graph().nodes;
            let nodes_len = nodes.len();
            assert!(nodes_len <= limits::MAX_GRAPH_NODES);
            let node_index = node.as_usize();
            let Some(node) = nodes.get(node_index) else {
                return false;
            };
            assert!(node_index < nodes_len);
            node.fanout.is_some()
        }
        _ => false,
    }
}

async fn already_queued(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i32,
    decision: DecisionIdentity,
) -> Result<bool, sqlx::Error> {
    let mut bodies = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT i.body FROM flow.inbox i JOIN flow.run r USING (run_id)
         WHERE i.run_id = $1 AND i.applied_at IS NULL AND i.dedupe_key LIKE $2 AND r.project_id = $3",
    )
    .bind(run)
    .bind(format!("external:control:{execution}:%"))
    .bind(project)
    .fetch(&mut **tx);
    let mut index = 0;
    while index < limits::MAX_LOG_RECORDS {
        let Some(body) = bodies.try_next().await? else {
            break;
        };
        if queued_decision(&codec::unpack(&body)?)? == Some(decision) {
            return Ok(true);
        }
        index += 1;
    }
    Ok(false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DecisionIdentity {
    Admitted(Option<FiringId>, u32),
    Routed(FiringId, u32),
}

fn decision_identity(event: &Event) -> Option<DecisionIdentity> {
    match event {
        Event::Admitted {
            firing, attempt, ..
        } => Some(DecisionIdentity::Admitted(*firing, *attempt)),
        Event::Routed {
            firing, attempt, ..
        } => Some(DecisionIdentity::Routed(*firing, *attempt)),
        _ => None,
    }
}

fn queued_decision(body: &str) -> Result<Option<DecisionIdentity>, sqlx::Error> {
    let event =
        serde_json::from_str::<Event>(body).map_err(|_| invalid("invalid queued control"))?;
    Ok(decision_identity(&event))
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
    let label = format!("external:recheck:{}:{request_id}", key.execution);
    if label.len() > 256 {
        return Err(invalid("invalid review identity"));
    }
    let firing = integer::<u32>(key.firing).map_err(|_| invalid("invalid review identity"))?;
    let attempt = integer::<u32>(key.attempt).map_err(|_| invalid("invalid review identity"))?;
    let firing = FiringId::new(firing);
    let Some((execution, seq, state)) = decision_state(pool, project, key.run_id).await? else {
        return Ok(false);
    };
    assert!(execution >= 0);
    assert!(seq >= 0);
    if execution != key.execution
        || !state.awaits_decision(&Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        })
    {
        return Ok(false);
    }
    assert!(label.len() > 0);
    let body =
        serde_json::to_string(&(firing, attempt)).map_err(|_| invalid("invalid review key"))?;
    assert!(body.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(body.len() > 0);
    let sent = sqlx::query(
        "WITH live AS (
            SELECT shard,run_id FROM flow.run
            WHERE project_id=$1 AND run_id=$2 AND execution=$3 AND next_seq=$4
              AND status IN ('running','waiting-budget') AND engine_version=$5 FOR SHARE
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

pub async fn cancel_execution(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM flow.run WHERE project_id = $1 AND run_id = $2",
    )
    .bind(project)
    .bind(run)
    .fetch_one(pool)
    .await?;
    if !valid_name(project) {
        return Err(invalid("invalid control identity"));
    }
    let body = encode(&Event::Cancel(Target::Root))?;
    persist_submission(
        pool,
        project,
        run,
        Submission {
            expected_execution: Some(execution),
            checked_at: None,
            request_id: "cancel-execution",
            body: &body,
            policy_decision: None,
            starts_attempt: false,
            dedicated_cancel: true,
            root_cancellation: true,
        },
    )
    .await
}

pub async fn cancel_execution_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM flow.run WHERE project_id = $1 AND run_id = $2",
    )
    .bind(project)
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    if !valid_name(project) {
        return Err(invalid("invalid control identity"));
    }
    let body = encode(&Event::Cancel(Target::Root))?;
    persist_submission_in(
        tx,
        project,
        run,
        Submission {
            expected_execution: Some(execution),
            checked_at: None,
            request_id: "cancel-execution",
            body: &body,
            policy_decision: None,
            starts_attempt: false,
            dedicated_cancel: true,
            root_cancellation: true,
        },
    )
    .await
}

fn execution_permitted(expected: Option<i32>, actual: i32) -> bool {
    match expected {
        Some(expected) => fence::permits(true, expected, actual),
        None => fence::permits(false, actual, actual),
    }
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
    assert!(matches!(
        event,
        Event::Deliver { .. }
            | Event::Cancel(_)
            | Event::Kill(_)
            | Event::Routed { .. }
            | Event::Admitted { .. }
    ));
    let body = encode(event)?;
    assert!(body.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(body.len() > 0);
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
        assert!(key.run_id == run);
        if ask {
            if body.len() + 256 > limits::MAX_PAYLOAD_BYTES {
                encode(&Event::Finished {
                    firing: *firing,
                    attempt: integer::<u32>(key.attempt)?,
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
            assert!(execution >= 0);
            assert!(seq >= 0);
            if !execution_permitted(expected_execution, execution) || !pending(state, event) {
                return Ok(false);
            }
            Some((execution, seq))
        }
    };
    persist_submission(
        pool,
        project,
        run,
        Submission {
            expected_execution,
            checked_at,
            request_id,
            body: &body,
            policy_decision: decision_identity(event),
            starts_attempt: matches!(
                event,
                Event::Admitted {
                    firing: Some(_),
                    decision: Admission::Admit,
                    ..
                }
            ),
            dedicated_cancel: false,
            root_cancellation: matches!(event, Event::Cancel(Target::Root)),
        },
    )
    .await
}

#[cfg(test)]
mod send_tests {
    use super::*;

    #[test]
    fn policy_dedupe_identity_preserves_kind_firing_and_attempt() -> Result<(), sqlx::Error> {
        let admitted = Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 2,
            decision: Admission::Admit,
        };
        let expected = decision_identity(&admitted);
        assert!(expected.is_some());
        assert!(queued_decision(&encode(&admitted)?)? == expected);
        let blocked = Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 2,
            decision: Admission::Block("reason".into()),
        };
        assert!(decision_identity(&blocked) == expected);
        for event in [
            Event::Routed {
                firing: FiringId::new(1),
                attempt: 2,
                choices: Vec::new(),
            },
            Event::Admitted {
                firing: None,
                attempt: 2,
                decision: Admission::Admit,
            },
            Event::Admitted {
                firing: Some(FiringId::new(2)),
                attempt: 2,
                decision: Admission::Admit,
            },
            Event::Admitted {
                firing: Some(FiringId::new(1)),
                attempt: 3,
                decision: Admission::Admit,
            },
            Event::Cancel(Target::Root),
        ] {
            assert!(decision_identity(&event) != expected);
        }
        Ok(())
    }

    #[test]
    fn web_entry_futures_are_send() {
        fn require_send<T: Send>(_: T) {}
        let check: fn(&PgPool, PreparedCalculation) = |pool, prepared| {
            require_send(cancel_execution(pool, "project", Uuid::nil(), 0));
            require_send(start_yaml(pool, "project", "key", "nodes: {}", Value::Null));
            require_send(start_calculation(pool, "project", "key", prepared));
        };
        let _ = check;
    }
}

pub async fn shadow(source: &str, log: &[Record]) -> Result<State, sqlx::Error> {
    let checked = definition(source)?;
    assert!(checked.graph().nodes.len() <= limits::MAX_GRAPH_NODES);
    replay(checked, log)
}
