//! Storage read behind the Factory Overview metrics (`GET .../metrics`).
//!
//! Port of the vendor data path: `workItems.ensureReady()` and `listShared()` (cards.js `#join`,
//! base.js `#listWithOps`, `toWorkItem`), `boards.load()`, and `boardPhaseOutcomes`
//! (boards/semantics.js). The arithmetic lives in `factory_metrics`; the route owns the window
//! and the HTTP shape.
//!
//! Fidelity notes:
//! - Stage history and stages are parsed only for cards with a factory run, as the vendor filters
//!   before it reads them. Work-item and source linkage is checked for every row, as the vendor's
//!   join does.
//! - Timestamps are epoch milliseconds, floored (JS `Date` precision).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use factory_boards::decl::{
    BoardDecl, ExitToolDecl, Flag, GoalDecl, OutcomeDecl, PhaseDecl, RunnerDecl, SourceClosedDecl,
};
use factory_boards::semantics::board_phase_outcomes;
use factory_boards::stored_board::{
    StoredBoard as RuleBoard, StoredPhase, compile_stored_board, merge_code_behaviour,
};
use factory_boards::Board;
use serde_json::{Map, Value, json};
use sqlx::{Executor, PgConnection, PgPool, Postgres, Row};

use super::factory_intake_registry::{RegistryError, registry_snapshot};
use super::factory_metrics::{
    CardInput, FactoryMetrics, MetricsError, PhaseOutcome, StageEntry, Window,
    compute_factory_metrics,
};

const WORK_BOARD_KEY: &str = "work";

/// Factory's code phase kinds (boards/work.js), with optional legacy Triage.
const WORK_PHASES: &[(&str, &str)] = &[
    ("intake", "resting"),
    ("planning", "working"),
    ("execute", "working"),
    ("pr-review", "working"),
    ("done", "terminal"),
    ("canceled", "terminal"),
];

#[derive(Debug)]
pub(super) enum MetricsStorageError {
    Sql(sqlx::Error),
    LegacyReviewPlacement { id: String },
    MissingWorkItem { id: String },
    MalformedRow { id: String, field: &'static str },
    UnparsableTimestamp { id: String, field: &'static str },
    UnsupportedBoard,
    Boards(RegistryError),
    Metrics(MetricsError),
}

impl std::fmt::Display for MetricsStorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sql(error) => write!(f, "{error}"),
            Self::LegacyReviewPlacement { id } => write!(f, "legacy review placement for {id}"),
            Self::MissingWorkItem { id } => write!(f, "no work item for card {id}"),
            Self::MalformedRow { id, field } => write!(f, "malformed card {id} field {field}"),
            Self::UnparsableTimestamp { id, field } => {
                write!(f, "unsupported card {id} timestamp {field}")
            }
            Self::UnsupportedBoard => f.write_str("project needs Factory board loading"),
            Self::Boards(error) => write!(f, "{error}"),
            Self::Metrics(error) => write!(f, "{error}"),
        }
    }
}

impl From<sqlx::Error> for MetricsStorageError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
    }
}

impl From<RegistryError> for MetricsStorageError {
    fn from(error: RegistryError) -> Self {
        Self::Boards(error)
    }
}

impl From<MetricsError> for MetricsStorageError {
    fn from(error: MetricsError) -> Self {
        Self::Metrics(error)
    }
}

fn malformed(id: &str, field: &'static str) -> MetricsStorageError {
    MetricsStorageError::MalformedRow {
        id: id.to_owned(),
        field,
    }
}

#[derive(Debug)]
struct HistoryEntry {
    stage: String,
    entered_at_ms: i64,
    exited_at_ms: Option<i64>,
    exited_by: Option<String>,
}

#[derive(Debug)]
struct SourceRow {
    attached: bool,
    integration_id: String,
    source_type: String,
}

#[derive(Debug)]
struct StoredCard {
    created_at_ms: i64,
    has_factory_run: bool,
    /// `(integration_id, source_type)` of the origin source; `None` renders as "manual".
    source: Option<(String, String)>,
    board: Option<String>,
    stages: Vec<String>,
    stage_history: Vec<HistoryEntry>,
}

fn declared<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|value| !value.is_null())
}

fn string_array(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn text_field(object: &Map<String, Value>, key: &str) -> Option<String> {
    declared(object, key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn runner_row(value: &Value) -> RunnerDecl {
    let Some(object) = value.as_object() else {
        return RunnerDecl::default();
    };
    RunnerDecl {
        context: text_field(object, "context"),
        skill: text_field(object, "skill"),
        instructions: text_field(object, "instructions"),
        goal: declared(object, "goal")
            .and_then(Value::as_object)
            .map(|goal| GoalDecl {
                objective: text_field(goal, "objective"),
                max_runs: goal.get("maxRuns").and_then(Value::as_f64),
            }),
    }
}

fn exit_tool_row(value: &Value) -> ExitToolDecl {
    match value {
        Value::String(id) => ExitToolDecl {
            id: id.clone(),
            ..ExitToolDecl::default()
        },
        Value::Object(object) => ExitToolDecl {
            id: object
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            auto_approve: declared(object, "autoApprove").map(|flag| match flag {
                Value::Bool(on) => Flag::Bool(*on),
                _ => Flag::Other,
            }),
            auto_approve_when: declared(object, "autoApproveWhen").cloned(),
            unknown_keys: object
                .keys()
                .any(|key| !matches!(key.as_str(), "id" | "autoApprove" | "autoApproveWhen")),
        },
        _ => ExitToolDecl {
            unknown_keys: true,
            ..ExitToolDecl::default()
        },
    }
}

fn outcome_rows(value: &Value) -> Option<Vec<OutcomeDecl>> {
    value
        .as_array()?
        .iter()
        .map(|item| {
            let object = item.as_object()?;
            Some(OutcomeDecl {
                key: object.get("key")?.as_str()?.to_owned(),
                label: text_field(object, "label"),
                to: object.get("to")?.as_str()?.to_owned(),
            })
        })
        .collect()
}

fn phase_row(index: usize, value: &Value) -> Option<StoredPhase> {
    let object = value.as_object()?;
    Some(StoredPhase {
        key: object.get("key")?.as_str()?.to_owned(),
        position: i32::try_from(index).ok()?,
        name: object.get("name")?.as_str()?.to_owned(),
        description: text_field(object, "description"),
        kind: object.get("kind")?.as_str()?.to_owned(),
        next_phases: match declared(object, "nextPhases") {
            Some(targets) => Some(string_array(targets)?),
            None => None,
        },
        runner: declared(object, "runner").map(runner_row),
        auto_start: object.get("autoStart").and_then(Value::as_bool).unwrap_or(false),
        auto_start_when: declared(object, "autoStartWhen").cloned(),
        exit_tool: declared(object, "exitTool").map(exit_tool_row),
        tools: match declared(object, "tools") {
            Some(tools) => string_array(tools)?,
            None => Vec::new(),
        },
        outcomes: match declared(object, "outcomes") {
            Some(outcomes) => outcome_rows(outcomes)?,
            None => Vec::new(),
        },
    })
}

fn board_row(definition: &Value) -> Option<RuleBoard> {
    let object = definition.as_object()?;
    let phases = object
        .get("phases")?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, phase)| phase_row(index, phase))
        .collect::<Option<Vec<_>>>()?;
    Some(RuleBoard {
        key: object.get("key")?.as_str()?.to_owned(),
        name: object.get("name")?.as_str()?.to_owned(),
        revision: 1,
        created_by: "factory".to_owned(),
        updated_by: "factory".to_owned(),
        description: text_field(object, "description"),
        phases,
    })
}

fn work_code_board() -> Option<Board> {
    let phases = super::factory_boards::WORK_CODE_PHASES
        .iter()
        .map(|phase| {
            (
                phase.key.to_owned(),
                PhaseDecl {
                    name: Some(phase.key.to_owned()),
                    kind: phase.kind.to_owned(),
                    next_phases: phase.next.iter().map(|next| (*next).to_owned()).collect(),
                    ..PhaseDecl::default()
                },
            )
        })
        .collect();
    Board::define(&BoardDecl {
        id: WORK_BOARD_KEY.to_owned(),
        name: Some("Work".to_owned()),
        initial_phase: "intake".to_owned(),
        source_closed: Some(SourceClosedDecl {
            completed: super::factory_boards::WORK_SOURCE_CLOSED[0].to_owned(),
            canceled: super::factory_boards::WORK_SOURCE_CLOSED[1].to_owned(),
        }),
        phases,
        ..BoardDecl::default()
    })
    .ok()
}

fn board_map(rows: &[(&str, &Value)], code: &Board) -> HashMap<String, Board> {
    let mut boards = HashMap::with_capacity(rows.len());
    for (key, definition) in rows {
        let compiled = if *key == WORK_BOARD_KEY {
            board_row(definition)
                .and_then(|row| merge_code_behaviour(&row, code).ok())
                .map(|merged| merged.board)
        } else {
            board_row(definition).and_then(|row| compile_stored_board(&row, None).ok())
        };
        if let Some(board) = compiled {
            boards.insert((*key).to_owned(), board);
        }
    }
    boards
}

fn phase_outcome(value: &str) -> PhaseOutcome {
    match value {
        "completed" => PhaseOutcome::Completed,
        "canceled" => PhaseOutcome::Canceled,
        "queued" => PhaseOutcome::Queued,
        "pipeline" => PhaseOutcome::Pipeline,
        _ => PhaseOutcome::Pipeline,
    }
}

fn card_item(board: Option<&str>) -> Value {
    match board {
        Some(key) => json!({ "board": key }),
        None => Value::Object(Map::new()),
    }
}

/// Everything the Overview metrics read, owned. Build with `load_overview_inputs`, then call
/// `overview_metrics` once per window.
#[derive(Debug)]
pub(super) struct OverviewInputs {
    cards: Vec<StoredCard>,
    boards: HashMap<String, Board>,
}

/// Reads the project's cards, sources, and boards in the same scope as the vendor's
/// `listShared` and `boards.load`.
pub(super) async fn load_overview_inputs(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<OverviewInputs, MetricsStorageError> {
    let sources = load_sources(pool, org_id, project_id).await?;
    let code = work_code_board().ok_or(MetricsStorageError::UnsupportedBoard)?;
    let snapshot = registry_snapshot(pool, org_id, project_id).await?;
    let rows: Vec<(&str, &Value)> = snapshot
        .stored
        .iter()
        .chain(snapshot.work.iter())
        .map(|board| (board.key.as_str(), &board.definition))
        .collect();
    let boards = board_map(&rows, &code);
    let rows = sqlx::query(CARDS_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await?;

    let mut cards = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: String = row.try_get("id")?;
        if !row.try_get::<bool, _>("has_work")? {
            // The vendor drops a board row whose work item is gone when it was tombstoned.
            if row.try_get::<bool, _>("tombstoned")? {
                continue;
            }
            return Err(MetricsStorageError::MissingWorkItem { id });
        }
        let work_item_id: String = row.try_get("work_item_id")?;
        let board: Option<String> = row.try_get("board")?;
        let work_sources = sources.get(&work_item_id).map(Vec::as_slice).unwrap_or(&[]);
        let primary = primary_source(work_sources);
        if board.as_deref() == Some("review")
            || (board.is_none() && primary.is_some_and(|s| s.source_type == "pull-request"))
        {
            return Err(MetricsStorageError::LegacyReviewPlacement { id });
        }

        let sessions: Value = row.try_get("sessions")?;
        let has_factory_run = has_factory_run(&id, &sessions)?;
        let (stages, stage_history) = if has_factory_run {
            let stages: Value = row.try_get("stages")?;
            let history: Value = row.try_get("stage_history")?;
            (stage_names(&id, &stages)?, stage_history(&id, &history)?)
        } else {
            (Vec::new(), Vec::new())
        };
        let created_at: DateTime<Utc> = row.try_get("created_at")?;
        cards.push(StoredCard {
            created_at_ms: created_at.timestamp_millis(),
            has_factory_run,
            source: primary.map(|s| (s.integration_id.clone(), s.source_type.clone())),
            board,
            stages,
            stage_history,
        });
    }
    Ok(OverviewInputs { cards, boards })
}

impl OverviewInputs {
    /// `computeFactoryMetrics` over the loaded Factory cards.
    pub(super) fn overview_metrics(
        &self,
        window: Window,
    ) -> Result<FactoryMetrics, MetricsStorageError> {
        let mut entries: Vec<StageEntry<'_>> =
            Vec::with_capacity(self.cards.iter().map(|c| c.stage_history.len()).sum());
        let mut stages: Vec<&str> =
            Vec::with_capacity(self.cards.iter().map(|c| c.stages.len()).sum());
        let mut spans = Vec::with_capacity(self.cards.len());
        for card in &self.cards {
            let entry_start = entries.len();
            entries.extend(card.stage_history.iter().map(|e| StageEntry {
                stage: e.stage.as_str(),
                entered_at_ms: e.entered_at_ms,
                exited_at_ms: e.exited_at_ms,
                exited_by: e.exited_by.as_deref(),
            }));
            let stage_start = stages.len();
            stages.extend(card.stages.iter().map(String::as_str));
            spans.push((entry_start..entries.len(), stage_start..stages.len()));
        }
        let items: Vec<Value> = self
            .cards
            .iter()
            .map(|card| card_item(card.board.as_deref()))
            .collect();
        let inputs: Vec<CardInput<'_, &Value>> = self
            .cards
            .iter()
            .zip(&spans)
            .zip(&items)
            .map(|((card, (history, held)), item)| CardInput {
                board: item,
                created_at_ms: card.created_at_ms,
                has_factory_run: card.has_factory_run,
                source: card
                    .source
                    .as_ref()
                    .map(|(integration, kind)| (integration.as_str(), kind.as_str())),
                stage_history: &entries[history.clone()],
                current_stages: &stages[held.clone()],
            })
            .collect();
        let outcome = board_phase_outcomes(&self.boards);
        Ok(compute_factory_metrics(&inputs, window, |item, stage| {
            phase_outcome(&outcome(item, stage))
        })?)
    }
}

const LEGACY_TABLE_SQL: &str = "SELECT to_regclass('work_items') IS NOT NULL";

const LATEST_LEGACY_SQL: &str = "SELECT id::text, floor(extract(epoch FROM updated_at) * 1000)::bigint \
     FROM work_items ORDER BY updated_at DESC, id DESC LIMIT 1";
const MARKER_TABLE_SQL: &str = "SELECT to_regclass('factory_work_item_split_state') IS NOT NULL";
const FINISHED_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_work_item_split_state \
     WHERE id = 'work_item_split' AND legacy_id = $1 \
     AND floor(extract(epoch FROM legacy_updated_at) * 1000)::bigint = $2)";

/// The original's `init` decides pending once for the whole legacy table (base.js:905-955): no
/// legacy rows, or a marker that names the newest legacy row, means done. Project scope does not
/// apply, so the arguments are kept only for the callers' signature.
pub(super) async fn legacy_split_pending(
    connection: &mut PgConnection,
) -> Result<bool, sqlx::Error> {
    let legacy_exists: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !legacy_exists {
        return Ok(false);
    }
    let Some((latest_id, latest_ms)): Option<(String, i64)> = sqlx::query_as(LATEST_LEGACY_SQL)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(false);
    };
    let marker_exists: bool = sqlx::query_scalar(MARKER_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !marker_exists {
        return Ok(true);
    }
    let finished: bool = sqlx::query_scalar(FINISHED_SQL)
        .bind(latest_id)
        .bind(latest_ms)
        .fetch_one(&mut *connection)
        .await?;
    Ok(!finished)
}

/// The split window memo, owned by the storage instance. Set once at boot from
/// `legacy_split_pending`, the original's init rule, and cleared when the boot backfill finishes.
/// Copy-on-lookup helpers read it; nothing re-queries per request.
#[derive(Clone, Default)]
pub(crate) struct SplitWindow(Arc<AtomicBool>);

impl SplitWindow {
    pub(super) fn pending(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(super) fn set(&self, pending: bool) {
        self.0.store(pending, Ordering::Release);
    }
}

const CARDS_SQL: &str = "SELECT b.id::text AS id, b.work_item_id, b.board, b.stages, \
     b.stage_history, b.sessions, b.created_at, \
     w.id IS NOT NULL AS has_work, \
     EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id = b.id) AS tombstoned \
     FROM factory_board_items b \
     LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
     WHERE b.org_id = $1 AND b.factory_project_id = $2 \
     ORDER BY b.created_at DESC, b.id DESC";

const SOURCES_SQL: &str = "SELECT s.work_item_id, s.integration_id, s.source_type, s.role \
     FROM factory_work_item_sources s \
     WHERE s.work_item_id IN (\
         SELECT b.work_item_id FROM factory_board_items b \
         WHERE b.org_id = $1 AND b.factory_project_id = $2) \
     ORDER BY s.created_at, s.id";

/// Sources per work item in `created_at, id` order, as the vendor's join reads them.
async fn load_sources(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<HashMap<String, Vec<SourceRow>>, sqlx::Error> {
    let rows = sqlx::query(SOURCES_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await?;
    let mut by_item: HashMap<String, Vec<SourceRow>> = HashMap::new();
    for row in &rows {
        let role: Option<String> = row.try_get("role")?;
        by_item
            .entry(row.try_get("work_item_id")?)
            .or_default()
            .push(SourceRow {
                attached: role.as_deref() == Some("attached"),
                integration_id: row.try_get("integration_id")?,
                source_type: row.try_get("source_type")?,
            });
    }
    Ok(by_item)
}

/// The origin source (`role` not `attached`), else the first source: `joinCard`'s choice.
fn primary_source(sources: &[SourceRow]) -> Option<&SourceRow> {
    sources
        .iter()
        .find(|source| !source.attached)
        .or_else(|| sources.first())
}

// Do not bypass seeding, board migrations, custom board compilation, or editing.
// An unedited built-in board is written by Factory itself. Some old installs
// have an extra Triage phase; its meaning is Pipeline in either definition.
const READY_WORK_PHASES_SQL: &str = "SELECT p.phase_key, p.kind \
    FROM factory_board_phases p \
    JOIN factory_boards b USING (org_id, factory_project_id, board_key) \
    JOIN factory_board_definition_versions v USING (org_id, factory_project_id) \
    WHERE p.org_id = $1 AND p.factory_project_id = $2 AND p.board_key = 'work' \
      AND b.created_by IN ('factory', 'factory:new-project') \
      AND b.updated_by IN ('factory', 'factory:new-project') \
      AND v.seeded_boards::jsonb ? 'work' \
      AND v.applied_migrations::jsonb ?& ARRAY[ \
          'self-review-switch-v1', 'auto-run-switch-v1', \
          'work-phase-runners-v1', 'work-phase-outcomes-v1' \
      ] \
      AND NOT EXISTS (SELECT 1 FROM factory_boards o \
          WHERE o.org_id = $1 AND o.factory_project_id = $2 AND o.board_key <> 'work') \
    ORDER BY p.position";

pub(super) async fn require_seeded_work<'c>(
    executor: impl Executor<'c, Database = Postgres>,
    org_id: &str,
    project_id: &str,
) -> Result<(), MetricsStorageError> {
    let mut phases = sqlx::query_as::<_, (String, String)>(READY_WORK_PHASES_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(executor)
        .await?;
    if phases
        .get(1)
        .is_some_and(|(key, kind)| key == "triage" && kind == "working")
    {
        phases.remove(1);
    }
    if phases
        .iter()
        .map(|(key, kind)| (key.as_str(), kind.as_str()))
        .eq(WORK_PHASES.iter().copied())
    {
        Ok(())
    } else {
        Err(MetricsStorageError::UnsupportedBoard)
    }
}

/// Epoch milliseconds, floored, for an RFC 3339 timestamp.
fn parse_ms(id: &str, field: &'static str, text: &str) -> Result<i64, MetricsStorageError> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .filter(|time| time.timestamp_subsec_millis() < 1000)
        .map(|time| time.timestamp_millis())
        .ok_or_else(|| MetricsStorageError::UnparsableTimestamp {
            id: id.to_owned(),
            field,
        })
}

/// `Object.keys(sessions).length > 0`.
fn has_factory_run(id: &str, sessions: &Value) -> Result<bool, MetricsStorageError> {
    match sessions {
        Value::Object(map) => Ok(!map.is_empty()),
        _ => Err(malformed(id, "sessions")),
    }
}

fn stage_names(id: &str, stages: &Value) -> Result<Vec<String>, MetricsStorageError> {
    let Value::Array(items) = stages else {
        return Err(malformed(id, "stages"));
    };
    items
        .iter()
        .map(|stage| {
            stage
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| malformed(id, "stages"))
        })
        .collect()
}

fn stage_history(id: &str, history: &Value) -> Result<Vec<HistoryEntry>, MetricsStorageError> {
    let Value::Array(items) = history else {
        return Err(malformed(id, "stage_history"));
    };
    items
        .iter()
        .map(|entry| -> Result<HistoryEntry, MetricsStorageError> {
            let Value::Object(map) = entry else {
                return Err(malformed(id, "stage_history"));
            };
            Ok(HistoryEntry {
                stage: string_field(id, map, "stage")?,
                entered_at_ms: parse_ms(id, "enteredAt", &string_field(id, map, "enteredAt")?)?,
                exited_at_ms: match map.get("exitedAt") {
                    None => None,
                    Some(Value::String(text)) => Some(parse_ms(id, "exitedAt", text)?),
                    Some(_) => return Err(malformed(id, "exitedAt")),
                },
                exited_by: match map.get("exitedBy") {
                    None => None,
                    Some(Value::String(actor)) => Some(actor.clone()),
                    Some(_) => return Err(malformed(id, "exitedBy")),
                },
            })
        })
        .collect()
}

fn string_field(
    id: &str,
    map: &Map<String, Value>,
    field: &'static str,
) -> Result<String, MetricsStorageError> {
    map.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| malformed(id, field))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase(key: &str, kind: &str, next: &[&str]) -> Value {
        json!({
            "key": key,
            "name": key,
            "description": null,
            "kind": kind,
            "runner": null,
            "nextPhases": next,
            "autoStart": false,
            "autoStartWhen": null,
            "exitTool": null,
            "tools": null,
            "outcomes": null,
        })
    }

    fn board(key: &str, phases: Vec<Value>) -> Value {
        json!({
            "key": key,
            "name": key,
            "description": null,
            "phases": phases,
        })
    }

    fn work_definition() -> Value {
        board(
            "work",
            vec![
                phase("intake", "resting", &["planning", "pr-review", "done", "canceled"]),
                phase("planning", "working", &["execute", "intake", "done", "canceled"]),
                phase("execute", "working", &["pr-review", "planning", "done", "canceled"]),
                phase(
                    "pr-review",
                    "working",
                    &["intake", "planning", "execute", "done", "canceled"],
                ),
                phase("done", "terminal", &["pr-review"]),
                phase("canceled", "terminal", &["intake", "pr-review"]),
            ],
        )
    }

    fn delivery_definition() -> Value {
        board(
            "delivery",
            vec![
                phase("backlog", "resting", &["build", "shipped", "dropped"]),
                phase("build", "working", &["shipped", "dropped", "backlog"]),
                phase("shipped", "terminal", &[]),
                phase("dropped", "terminal", &[]),
            ],
        )
    }

    fn boards_of(definitions: &[Value]) -> HashMap<String, Board> {
        let code = work_code_board().unwrap();
        let rows: Vec<(&str, &Value)> = definitions
            .iter()
            .map(|definition| (definition["key"].as_str().unwrap(), definition))
            .collect();
        board_map(&rows, &code)
    }

    fn outcome(
        boards: &HashMap<String, Board>,
        board_key: Option<&str>,
        stage: &str,
    ) -> PhaseOutcome {
        let rule = board_phase_outcomes(boards);
        phase_outcome(&rule(&card_item(board_key), stage))
    }

    #[test]
    fn work_board_outcomes_match_the_code_definition() {
        let boards = boards_of(&[work_definition()]);
        assert_eq!(outcome(&boards, None, "intake"), PhaseOutcome::Queued);
        for stage in ["planning", "execute", "pr-review"] {
            assert_eq!(outcome(&boards, None, stage), PhaseOutcome::Pipeline, "{stage}");
        }
        assert_eq!(outcome(&boards, None, "done"), PhaseOutcome::Completed);
        assert_eq!(outcome(&boards, None, "canceled"), PhaseOutcome::Canceled);
    }

    #[test]
    fn custom_board_uses_its_own_terminal_phases() {
        let boards = boards_of(&[work_definition(), delivery_definition()]);
        assert_eq!(
            outcome(&boards, Some("delivery"), "backlog"),
            PhaseOutcome::Queued
        );
        assert_eq!(
            outcome(&boards, Some("delivery"), "build"),
            PhaseOutcome::Pipeline
        );
        assert_eq!(
            outcome(&boards, Some("delivery"), "shipped"),
            PhaseOutcome::Completed
        );
        assert_eq!(
            outcome(&boards, Some("delivery"), "dropped"),
            PhaseOutcome::Canceled
        );
    }

    #[test]
    fn card_without_a_board_uses_work_alongside_custom_boards() {
        let boards = boards_of(&[work_definition(), delivery_definition()]);
        assert_eq!(outcome(&boards, None, "intake"), PhaseOutcome::Queued);
        assert_eq!(outcome(&boards, None, "done"), PhaseOutcome::Completed);
    }

    #[test]
    fn unknown_phase_and_uninstalled_board_are_pipeline() {
        let boards = boards_of(&[work_definition(), delivery_definition()]);
        for stage in ["triage", "backlog"] {
            assert_eq!(outcome(&boards, None, stage), PhaseOutcome::Pipeline, "{stage}");
        }
        for stage in ["shipped", "done", "backlog"] {
            assert_eq!(
                outcome(&boards, Some("ghost"), stage),
                PhaseOutcome::Pipeline,
                "{stage}"
            );
        }
    }

    #[test]
    fn invalid_stored_board_is_not_installed() {
        let broken = board("delivery", vec![phase("backlog", "bogus", &[])]);
        let boards = boards_of(&[broken]);
        assert_eq!(
            outcome(&boards, Some("delivery"), "backlog"),
            PhaseOutcome::Pipeline
        );
    }

    #[test]
    fn edited_work_row_without_done_falls_back_to_its_first_terminal_phase() {
        let edited = board(
            "work",
            vec![
                phase("intake", "resting", &["planning", "finished", "canceled"]),
                phase("planning", "working", &["finished", "canceled"]),
                phase("finished", "terminal", &[]),
                phase("canceled", "terminal", &[]),
            ],
        );
        let boards = boards_of(&[edited]);
        assert_eq!(outcome(&boards, None, "finished"), PhaseOutcome::Completed);
        assert_eq!(outcome(&boards, None, "canceled"), PhaseOutcome::Canceled);
    }
}
