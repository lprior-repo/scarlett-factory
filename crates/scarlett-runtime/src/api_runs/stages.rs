mod usage;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use scarlett_flow::engine::{Outcome, Status};
use scarlett_flow::{Event, FiringSnapshot, Record, StageSnapshot, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::{ApiRunError, Scope};
use crate::flow::owner::wire;
use crate::flow::store::{codec, types};

mod branches;
pub mod catchup;
mod output;

pub use branches::{Branch, branch_slot};
pub use output::offload_outputs;

mod context;
pub use context::context_window;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageState {
    Pending,
    Running,
    Retrying,
    Succeeded,
    PartiallySucceeded,
    Failed,
    Skipped,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stage {
    pub id: String,
    pub name: String,
    pub handler: String,
    pub status: StageState,
    pub node_id: String,
    pub visit: u32,
    #[serde(skip)]
    pub(crate) execution: i32,
    #[serde(skip)]
    pub(crate) firing: u32,
    #[serde(skip)]
    pub(crate) attempt: u32,
    pub first_event_seq: u64,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub outcome: Option<OutcomeView>,
    pub usage: Value,
    pub branch: Option<Branch>,
    pub output_bytes: Option<usize>,
    #[serde(default)]
    pub usage_by_model: Vec<Value>,
}

impl Stage {
    pub fn coordinates(&self) -> (i32, u32, u32) {
        (self.execution, self.firing, self.attempt)
    }

    pub fn matches_id(&self, value: &str) -> bool {
        if self.id == value {
            return true;
        }
        let Some((firing, index)) = branch_slot(value) else {
            return false;
        };
        let Some(branch) = &self.branch else {
            return false;
        };
        let Some((group, rest)) = value.strip_prefix("branch:").and_then(|v| v.split_once(':')) else {
            return false;
        };
        let Some((_, name)) = rest.split_once(':') else {
            return false;
        };
        let group_node = group.rsplit_once('@').map(|(node, _)| node);
        let stored_node = branch.group_id.rsplit_once('@').map(|(node, _)| node);
        branch.firing == firing && branch.index == index && group_node == stored_node
            && self.node_id == name
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutcomeView {
    pub status: StageState,
    pub output: Value,
    pub class: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Projection {
    pub stages: Vec<Stage>,
    pub last_event_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug)]
struct StageEvents {
    first_seq: u64,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

pub struct Loaded {
    pub graph_digest: String,
    pub compiled: Vec<u8>,
    pub projection: Projection,
}

impl Loaded {
    pub fn graph(&self) -> serde_json::Result<scarlett_flow::graph::Graph> {
        serde_json::from_slice(&self.compiled)
    }
}

fn invalid(message: impl Into<String>) -> ApiRunError {
    ApiRunError::Database(message.into())
}

async fn read_transaction(pool: &PgPool) -> Result<Transaction<'_, Postgres>, ApiRunError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub async fn load(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
) -> Result<Option<Loaded>, ApiRunError> {
    load_projection(pool, scope, run_id, false).await
}

pub async fn load_with_usage(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
) -> Result<Option<Loaded>, ApiRunError> {
    load_projection(pool, scope, run_id, true).await
}

pub async fn completed_stages(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
) -> Result<Option<(i32, Vec<Stage>)>, ApiRunError> {
    let mut tx = read_transaction(pool).await?;
    let loaded = load_in(&mut tx, scope, run_id, false).await?;
    tx.commit().await?;
    Ok(loaded.map(|(loaded, execution)| {
        let mut stages: Vec<Stage> = loaded
            .projection
            .stages
            .into_iter()
            .filter(|stage| matches!(stage.status, StageState::Succeeded | StageState::PartiallySucceeded))
            .collect();
        stages.sort_by_key(|stage| (stage.execution, stage.finished_at, stage.first_event_seq));
        (execution, stages)
    }))
}

async fn load_projection(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
    with_usage: bool,
) -> Result<Option<Loaded>, ApiRunError> {
    let mut tx = read_transaction(pool).await?;
    let loaded = load_in(&mut tx, scope, run_id, with_usage).await?;
    tx.commit().await?;
    Ok(loaded.map(|(loaded, _)| loaded))
}

async fn load_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run_id: Uuid,
    with_usage: bool,
) -> Result<Option<(Loaded, i32)>, ApiRunError> {
    let row = sqlx::query(
        "SELECT f.execution, f.next_seq, f.log_bytes, f.graph_digest, g.body
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         JOIN flow.graph g ON g.digest = f.graph_digest
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let execution: i32 = row.try_get("execution")?;
    let next_seq: i64 = row.try_get("next_seq")?;
    let log_bytes: i64 = row.try_get("log_bytes")?;
    let digest: Vec<u8> = row.try_get("graph_digest")?;
    let compiled: Vec<u8> = row.try_get("body")?;
    if !(0..=100_000).contains(&next_seq)
        || !(0..=64 * 1024 * 1024).contains(&log_bytes)
        || execution < 0
        || Sha256::digest(&compiled).as_slice() != digest.as_slice()
    {
        return Err(invalid("invalid run projection bounds"));
    }
    let rows = sqlx::query(
        "SELECT execution, first_seq, count, body, recorded_at FROM flow.record
         WHERE run_id = $1 AND execution <= $2 ORDER BY execution, first_seq LIMIT 100001",
    )
    .bind(run_id)
    .bind(execution)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() > 100_000 {
        return Err(invalid("run history bounds exceeded"));
    }
    let mut stored = Vec::<types::Record>::new();
    let mut times = Vec::<DateTime<Utc>>::new();
    let mut expected = 0i64;
    let mut bytes = 0i64;
    let mut total_bytes = 0i64;
    let mut total_records = 0i64;
    let mut active_execution = None;
    let mut projections = Vec::new();
    let mut labels = BTreeSet::new();
    for row in rows {
        let record_execution: i32 = row.try_get("execution")?;
        if active_execution != Some(record_execution) {
            if let Some(previous) = active_execution {
                append_execution(tx, scope, run_id, previous, with_usage, &compiled,
                    &stored, &times, &mut projections, &mut labels).await?;
                stored.clear();
                times.clear();
            }
            active_execution = Some(record_execution);
            expected = 0;
            bytes = 0;
        }
        let first_seq: i64 = row.try_get("first_seq")?;
        let count: i32 = row.try_get("count")?;
        let body: Vec<u8> = row.try_get("body")?;
        if first_seq != expected || count <= 0 {
            return Err(invalid("run record gap"));
        }
        let batch = codec::decode(&body)?;
        if batch.len() != usize::try_from(count).map_err(|_| invalid("record count"))? {
            return Err(invalid("run record count mismatch"));
        }
        let body_bytes = i64::try_from(body.len()).map_err(|_| invalid("record bytes"))?;
        bytes = bytes.checked_add(body_bytes).ok_or_else(|| invalid("record byte overflow"))?;
        total_bytes = total_bytes.checked_add(body_bytes).ok_or_else(|| invalid("record byte overflow"))?;
        total_records = total_records.checked_add(i64::from(count))
            .ok_or_else(|| invalid("record count overflow"))?;
        if total_bytes > 64 * 1024 * 1024 || total_records > 100_000 {
            return Err(invalid("run history bounds exceeded"));
        }
        expected = expected
            .checked_add(i64::from(count))
            .ok_or_else(|| invalid("record sequence overflow"))?;
        let recorded_at = row.try_get("recorded_at")?;
        for record in batch {
            stored.push(record);
            times.push(recorded_at);
        }
    }
    if active_execution == Some(execution) {
        if expected != next_seq || bytes != log_bytes {
            return Err(invalid("run log bounds mismatch"));
        }
    } else if next_seq != 0 || log_bytes != 0 {
        return Err(invalid("run log bounds mismatch"));
    }
    if let Some(previous) = active_execution {
        append_execution(tx, scope, run_id, previous, with_usage, &compiled,
            &stored, &times, &mut projections, &mut labels).await?;
    }
    let mut loaded = assemble(compiled, &[], &[], BTreeMap::new())?;
    loaded.projection.stages = projections;
    if let Some(last) = times.last() {
        loaded.projection.last_event_at = *last;
    }
    Ok(Some((loaded, execution)))
}

async fn append_execution(
    tx: &mut Transaction<'_, Postgres>, scope: &Scope, run_id: Uuid, execution: i32,
    with_usage: bool, compiled: &[u8], stored: &[types::Record], times: &[DateTime<Utc>],
    stages: &mut Vec<Stage>, labels: &mut BTreeSet<String>,
) -> Result<(), ApiRunError> {
    if stages.len().saturating_add(stored.len()) > 100_000 {
        return Err(invalid("run history bounds exceeded"));
    }
    let usage = if with_usage { usage::load(tx, scope, run_id, execution).await? } else { BTreeMap::new() };
    let mut projection = assemble(compiled.to_vec(), stored, times, usage)?.projection;
    let mut renamed = BTreeMap::new();
    for stage in &mut projection.stages {
        stage.execution = execution;
        let original = stage.id.clone();
        if labels.contains(&stage.id) {
            stage.id = format!("{}/e{}@{}", stage.node_id, execution, stage.visit);
        }
        if !labels.insert(stage.id.clone()) {
            return Err(invalid("duplicate stage label"));
        }
        renamed.insert(original, stage.id.clone());
        if let Some(branch) = &mut stage.branch {
            if let Some(id) = renamed.get(&branch.group_id) {
                branch.group_id = id.clone();
            }
        }
    }
    stages.extend(projection.stages);
    Ok(())
}

fn assemble(
    compiled: Vec<u8>,
    stored: &[types::Record],
    times: &[DateTime<Utc>],
    usage: BTreeMap<u32, usage::StageUsage>,
) -> Result<Loaded, ApiRunError> {
    let graph = serde_json::from_slice::<scarlett_flow::graph::Graph>(&compiled)
        .map_err(|error| invalid(error.to_string()))?;
    let checked =
        scarlett_flow::check(graph).map_err(|issues| invalid(format!("{issues:?}")))?;
    if serde_json::to_vec(checked.graph()).map_err(|error| invalid(error.to_string()))? != compiled
    {
        return Err(invalid("run graph digest mismatch"));
    }
    let projection = rebuild(checked, stored, times, usage)?;
    Ok(Loaded {
        graph_digest: crate::api_runs::blobs::BlobHash::of(&compiled).to_string(),
        compiled,
        projection,
    })
}

fn rebuild(
    checked: scarlett_flow::CheckedGraph,
    stored: &[types::Record],
    times: &[DateTime<Utc>],
    usage: BTreeMap<u32, usage::StageUsage>,
) -> Result<Projection, ApiRunError> {
    let decoded = stored
        .iter()
        .map(wire::decode)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    let mut branches = branches::Branches::new(&decoded);
    let state = scarlett_flow::replay::observe_replay(scarlett_flow::start(checked), &decoded, |state, record| {
        branches.observe(state, record);
    }).map_err(|error| invalid(error.to_string()))?;
    let timed = decoded
        .iter()
        .zip(times.iter().copied())
        .enumerate()
        .map(|(index, (record, recorded_at))| {
            Ok(TimedRecord {
                seq: u64::try_from(index)
                    .map_err(|_| invalid("record sequence"))?
                    .saturating_add(1),
                recorded_at,
                record,
            })
        })
        .collect::<Result<Vec<_>, ApiRunError>>()?;
    let last_event_at = times.last().copied().unwrap_or_else(Utc::now);
    Ok(project_with_usage(&state, &timed, last_event_at, usage, branches))
}

pub struct TimedRecord<'a> {
    pub seq: u64,
    pub recorded_at: DateTime<Utc>,
    pub record: &'a Record,
}

pub fn handler(kind: &str) -> &'static str {
    match kind {
        "model" => "agent",
        "process" | "judge" => "command",
        "ask" => "human",
        "workflow" => "wait",
        "noop" => "start",
        "publish" => "exit",
        _ => "wait",
    }
}

pub fn stage_id(node_id: &str, visit: u32) -> String {
    format!("{node_id}@{visit}")
}

pub fn parse_stage_id(value: &str) -> Option<(&str, u32)> {
    if value.len() > 512 || value.chars().any(char::is_control) {
        return None;
    }
    let (node, visit) = value.rsplit_once('@')?;
    let visit = stage_number(visit).filter(|visit| *visit > 0)?;
    (!node.is_empty()).then_some((node, visit))
}

fn stage_number(value: &str) -> Option<u32> {
    if !value.bytes().all(|byte| byte.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return None;
    }
    value.parse().ok()
}

pub fn terminal_state(status: Status) -> StageState {
    match status {
        Status::Success => StageState::Succeeded,
        Status::PartialSuccess => StageState::PartiallySucceeded,
        Status::Failure | Status::TimedOut => StageState::Failed,
        Status::Skipped => StageState::Skipped,
        Status::Cancelled => StageState::Cancelled,
    }
}

fn firing_state(firing: &FiringSnapshot, kind: &str) -> StageState {
    if let Some(outcome) = &firing.outcome {
        return terminal_state(outcome.status);
    }
    if firing.cancelled || firing.killed {
        return StageState::Cancelled;
    }
    match firing.stage {
        StageSnapshot::Admitting => StageState::Pending,
        StageSnapshot::Running if firing.started => StageState::Running,
        StageSnapshot::Running => StageState::Pending,
        StageSnapshot::Waiting if matches!(kind, "ask" | "workflow") => StageState::Running,
        StageSnapshot::Waiting => StageState::Retrying,
        StageSnapshot::Routing => StageState::Running,
        StageSnapshot::Done => StageState::Failed,
    }
}

fn outcome_view(outcome: &Outcome) -> OutcomeView {
    OutcomeView {
        status: terminal_state(outcome.status),
        output: outcome.output.as_ref().clone(),
        class: outcome.class.clone(),
        message: outcome.message.clone(),
    }
}

fn event_firing(record: &Record) -> Option<(u32, u32, bool, bool)> {
    match record {
        Record::Host(Event::Admitted {
            firing: Some(firing),
            attempt,
            ..
        }) => Some((firing.get(), *attempt, false, false)),
        Record::Host(Event::StepStarted { firing, attempt }) => {
            Some((firing.get(), *attempt, true, false))
        }
        Record::Host(Event::Finished {
            firing, attempt, ..
        }) => Some((firing.get(), *attempt, false, true)),
        Record::Host(Event::Routed {
            firing, attempt, ..
        })
        | Record::Host(Event::Elapsed { firing, attempt }) => {
            Some((firing.get(), *attempt, false, false))
        }
        Record::Applied { firing, .. } => Some((firing.get(), 0, false, false)),
        _ => None,
    }
}

fn stage_events(records: &[TimedRecord<'_>]) -> BTreeMap<u32, StageEvents> {
    let mut result = BTreeMap::<u32, StageEvents>::new();
    for timed in records {
        update_event(&mut result, timed);
    }
    result
}

fn update_event(result: &mut BTreeMap<u32, StageEvents>, timed: &TimedRecord<'_>) {
        let Some((firing, attempt, started, finished)) = event_firing(timed.record) else {
            return;
        };
        let entry = result.entry(firing).or_insert(StageEvents {
            first_seq: timed.seq.max(1),
            started_at: None,
            finished_at: None,
        });
        if started {
            entry.started_at = Some(timed.recorded_at);
        }
        if finished {
            entry.finished_at = Some(timed.recorded_at);
        }
        let _ = attempt;
}

fn project_with_usage(
    state: &State,
    records: &[TimedRecord<'_>],
    last_event_at: DateTime<Utc>,
    usage: BTreeMap<u32, usage::StageUsage>,
    branches: branches::Branches,
) -> Projection {
    project_events(state, stage_events(records), last_event_at, usage, branches)
}

fn project_events(
    state: &State,
    events: BTreeMap<u32, StageEvents>,
    last_event_at: DateTime<Utc>,
    mut usage: BTreeMap<u32, usage::StageUsage>,
    mut branches: branches::Branches,
) -> Projection {
    let graph = state.live().graph();
    let mut parent: BTreeMap<u32, u32> = BTreeMap::new();
    for firing in state.firing_snapshots() {
        if let Some((from, _)) = state.firing_input_sources(firing.id).next() {
            parent.insert(firing.id.get(), from.get());
        }
    }
    for firing in state.firing_snapshots() {
        if usage.contains_key(&firing.id.get()) {
            continue;
        }
        if let Some(totals) = firing.outcome.as_ref()
            .and_then(|outcome| outcome.metrics.get("prompt.usage"))
            .and_then(usage::StageUsage::from_prompt_metric)
        {
            usage.insert(firing.id.get(), totals);
        }
    }
    let mut root_usage: BTreeMap<u32, usage::StageUsage> = BTreeMap::new();
    for (firing, totals) in usage {
        let root = usage_root(firing, &parent);
        root_usage.entry(root).or_default().absorb(totals);
    }
    let mut visits = BTreeMap::<u32, u32>::new();
    let mut stages = Vec::new();
    for firing in state.firing_snapshots() {
        let Some(node) = graph.nodes.get(firing.node.as_usize()) else {
            continue;
        };
        let visit = visits.get(&firing.node.get()).copied().unwrap_or(1);
        visits.insert(firing.node.get(), visit.saturating_add(1));
        let timing = events
            .get(&firing.id.get())
            .copied()
            .unwrap_or(StageEvents {
                first_seq: 1,
                started_at: None,
                finished_at: None,
            });
        let outcome = firing.outcome.as_ref().map(outcome_view);
        let status = firing_state(&firing, &node.kind);
        let terminal = !matches!(status, StageState::Pending | StageState::Running | StageState::Retrying);
        let (usage, usage_by_model) = match root_usage.remove(&firing.id.get()) {
            Some(totals) => totals.present(terminal),
            None => (json!({"tokens": {}}), Vec::new()),
        };
        let id = stage_id(&node.name, visit);
        let parallel = branches::is_parallel(graph, firing.node);
        let branch = branches.record(firing.id, &id, parallel);
        stages.push(Stage {
            id,
            branch,
            output_bytes: None,
            name: node.name.clone(),
            handler: if parallel && node.kind == "noop" {
                "parallel"
            } else {
                handler(&node.kind)
            }.to_owned(),
            status,
            node_id: node.name.clone(),
            visit,
            execution: 0,
            firing: firing.id.get(),
            attempt: firing.attempt,
            first_event_seq: timing.first_seq,
            started_at: timing.started_at,
            finished_at: outcome.as_ref().and(timing.finished_at),
            outcome,
            usage,
            usage_by_model,
        });
    }
    Projection {
        stages,
        last_event_at,
    }
}

fn usage_root(firing: u32, parent: &BTreeMap<u32, u32>) -> u32 {
    let mut root = firing;
    for _ in 0..parent.len() {
        match parent.get(&root) {
            Some(&next) => root = next,
            None => return root,
        }
    }
    root
}

pub fn projection_json(stage: &Stage) -> Value {
    let completion = stage.outcome.as_ref().map(|outcome| {
        json!({
            "outcome": outcome.status,
            "failure_reason": outcome.class,
            "notes": outcome.message,
            "timestamp": stage.finished_at,
        })
    });
    let output = stage.outcome.as_ref().map(|outcome| &outcome.output);
    json!({
        "first_event_seq": stage.first_event_seq,
        "usage": stage.usage,
        "usage_by_model": stage.usage_by_model,
        "state": stage.status,
        "completion": completion,
        "output": output,
        "output_bytes": stage.output_bytes,
        "parallel_branch_id": stage.branch.as_ref().map(|branch| format!("{}:{}", branch.group_id, branch.index)),
        "started_at": stage.started_at,
    })
}

pub fn command_output(stage: &Stage) -> Option<(&str, &str)> {
    let output = stage.outcome.as_ref()?.output.as_object()?;
    Some((
        output.get("stdout")?.as_str()?,
        output.get("stderr")?.as_str()?,
    ))
}

pub fn slice_bytes(value: &str, offset: usize, limit: usize) -> (&str, bool) {
    let bytes = value.as_bytes();
    let start = offset.min(bytes.len());
    let end = start.saturating_add(limit).min(bytes.len());
    let mut slice_start = start;
    let mut slice_end = end;
    while slice_start < slice_end && !value.is_char_boundary(slice_start) {
        slice_start += 1;
    }
    while slice_end > slice_start && !value.is_char_boundary(slice_end) {
        slice_end -= 1;
    }
    let slice = if slice_start == slice_end { "" } else { &value[slice_start..slice_end] };
    (slice, end < bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_ancestry_terminates_for_cycles() {
        let parents = BTreeMap::from([(1, 2), (2, 1), (3, 2)]);
        assert_eq!(usage_root(3, &parents), 2);
        assert_eq!(usage_root(9, &parents), 9);
        assert_eq!(usage_root(3, &BTreeMap::from([(3, 2), (2, 1)])), 1);
    }

    #[test]
    fn stage_ids_preserve_node_paths_and_visit() {
        assert_eq!(parse_stage_id("node@with@2"), Some(("node@with", 2)));
        for node in ["unit/e0", "unit/test/e2", "unit/east", "/e2"] {
            assert_eq!(parse_stage_id(&stage_id(node, 1)), Some((node, 1)));
        }
        for invalid in ["node@0", "node@01", "node@+1", "node@bad", "node@", "node", "@1"] {
            assert_eq!(parse_stage_id(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn command_slices_respect_offsets_limits_and_utf8() {
        assert_eq!(slice_bytes("abcdef", 2, 3), ("cde", true));
        assert_eq!(slice_bytes("abcdef", 99, 3), ("", false));
        assert_eq!(slice_bytes("aéb", 1, 1), ("", true));
        assert_eq!(slice_bytes("aéb", 1, 2), ("é", true));
        assert_eq!(slice_bytes("aéb", 1, 3), ("éb", false));
        assert_eq!(slice_bytes("aéb", 2, 0), ("", true));
    }

    #[test]
    fn terminal_statuses_cover_every_engine_status() {
        assert_eq!(terminal_state(Status::Success), StageState::Succeeded);
        assert_eq!(
            terminal_state(Status::PartialSuccess),
            StageState::PartiallySucceeded
        );
        assert_eq!(terminal_state(Status::Failure), StageState::Failed);
        assert_eq!(terminal_state(Status::TimedOut), StageState::Failed);
        assert_eq!(terminal_state(Status::Skipped), StageState::Skipped);
        assert_eq!(terminal_state(Status::Cancelled), StageState::Cancelled);
    }
}
