use std::collections::BTreeMap;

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
    pub first_event_seq: u64,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub outcome: Option<OutcomeView>,
    pub usage: Value,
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
    pub graph_source: String,
    pub graph_digest: String,
    pub graph: scarlett_flow::graph::Graph,
    pub projection: Projection,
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
    let mut tx = read_transaction(pool).await?;
    let row = sqlx::query(
        "SELECT f.execution, f.next_seq, f.log_bytes, f.graph_digest, g.source, g.body
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         JOIN flow.graph g ON g.digest = f.graph_digest
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let execution: i32 = row.try_get("execution")?;
    let next_seq: i64 = row.try_get("next_seq")?;
    let log_bytes: i64 = row.try_get("log_bytes")?;
    let digest: Vec<u8> = row.try_get("graph_digest")?;
    let graph_source: String = row.try_get("source")?;
    let compiled: Vec<u8> = row.try_get("body")?;
    if !(0..=100_000).contains(&next_seq)
        || !(0..=64 * 1024 * 1024).contains(&log_bytes)
        || execution < 0
        || Sha256::digest(&compiled).as_slice() != digest.as_slice()
    {
        return Err(invalid("invalid run projection bounds"));
    }
    let rows = sqlx::query(
        "SELECT first_seq, count, body, recorded_at FROM flow.record
         WHERE run_id = $1 AND execution = $2 ORDER BY first_seq",
    )
    .bind(run_id)
    .bind(execution)
    .fetch_all(&mut *tx)
    .await?;
    let mut stored = Vec::<types::Record>::new();
    let mut times = Vec::<DateTime<Utc>>::new();
    let mut expected = 0i64;
    let mut bytes = 0i64;
    for row in rows {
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
        bytes = bytes
            .checked_add(i64::try_from(body.len()).map_err(|_| invalid("record bytes"))?)
            .ok_or_else(|| invalid("record byte overflow"))?;
        expected = expected
            .checked_add(i64::from(count))
            .ok_or_else(|| invalid("record sequence overflow"))?;
        let recorded_at = row.try_get("recorded_at")?;
        for record in batch {
            stored.push(record);
            times.push(recorded_at);
        }
    }
    if expected != next_seq || bytes != log_bytes || stored.len() > 100_000 {
        return Err(invalid("run log bounds mismatch"));
    }
    tx.commit().await?;
    assemble(graph_source, &compiled, &stored, &times).map(Some)
}

fn assemble(
    graph_source: String,
    compiled: &[u8],
    stored: &[types::Record],
    times: &[DateTime<Utc>],
) -> Result<Loaded, ApiRunError> {
    let graph = serde_json::from_slice::<scarlett_flow::graph::Graph>(compiled)
        .map_err(|error| invalid(error.to_string()))?;
    let checked =
        scarlett_flow::check(graph.clone()).map_err(|issues| invalid(format!("{issues:?}")))?;
    if serde_json::to_vec(checked.graph()).map_err(|error| invalid(error.to_string()))? != compiled
    {
        return Err(invalid("run graph digest mismatch"));
    }
    let projection = rebuild(checked, &graph, stored, times)?;
    Ok(Loaded {
        graph_source,
        graph_digest: crate::api_runs::blobs::BlobHash::of(compiled).to_string(),
        graph,
        projection,
    })
}

fn rebuild(
    checked: scarlett_flow::CheckedGraph,
    graph: &scarlett_flow::graph::Graph,
    stored: &[types::Record],
    times: &[DateTime<Utc>],
) -> Result<Projection, ApiRunError> {
    let decoded = stored
        .iter()
        .map(wire::decode)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    let state =
        scarlett_flow::replay(checked, &decoded).map_err(|error| invalid(error.to_string()))?;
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
    Ok(project(&state, graph, &timed, last_event_at))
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
    if value.is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
        return None;
    }
    let (node, visit) = value.rsplit_once('@')?;
    if node.is_empty() || visit.starts_with('+') || (visit.len() > 1 && visit.starts_with('0')) {
        return None;
    }
    let visit = visit.parse::<u32>().ok().filter(|visit| *visit > 0)?;
    Some((node, visit))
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
        let Some((firing, attempt, started, finished)) = event_firing(timed.record) else {
            continue;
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
    result
}

pub fn project(
    state: &State,
    graph: &scarlett_flow::graph::Graph,
    records: &[TimedRecord<'_>],
    last_event_at: DateTime<Utc>,
) -> Projection {
    let events = stage_events(records);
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
        stages.push(Stage {
            id: stage_id(&node.name, visit),
            name: node.name.clone(),
            handler: handler(&node.kind).to_owned(),
            status: firing_state(&firing, &node.kind),
            node_id: node.name.clone(),
            visit,
            first_event_seq: timing.first_seq,
            started_at: timing.started_at,
            finished_at: outcome.as_ref().and(timing.finished_at),
            outcome,
            usage: json!({"tokens": {}}),
        });
    }
    Projection {
        stages,
        last_event_at,
    }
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
        "state": stage.status,
        "completion": completion,
        "output": output,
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
    (&value[slice_start..slice_end], end < bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_ids_split_at_the_last_separator() {
        assert_eq!(parse_stage_id("node@with@2"), Some(("node@with", 2)));
        assert_eq!(parse_stage_id("node@0"), None);
        assert_eq!(parse_stage_id("node@01"), None);
        assert_eq!(parse_stage_id("node"), None);
    }

    #[test]
    fn command_slices_respect_offsets_limits_and_utf8() {
        assert_eq!(slice_bytes("abcdef", 2, 3), ("cde", true));
        assert_eq!(slice_bytes("abcdef", 99, 3), ("", false));
        assert_eq!(slice_bytes("aéb", 1, 1), ("", true));
        assert_eq!(slice_bytes("aéb", 1, 2), ("é", false));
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
