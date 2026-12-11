//! Storage read behind the Factory Overview metrics (`GET .../metrics`).
//!
//! Port of the vendor data path: `workItems.ensureReady()` and `listShared()` (cards.js `#join`,
//! base.js `#listWithOps`, `toWorkItem`), `boards.load()`, and `boardPhaseOutcomes`
//! (boards/semantics.js). The arithmetic lives in `factory_metrics`; the route owns the window
//! and the HTTP shape.
//!
//! The native slice reads Factory Work and custom boards through the same registry snapshot as
//! `boards.load`, so each card is priced by its own board's phase kinds. Rows requiring legacy
//! migration or more permissive JavaScript timestamp parsing go through the original.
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
use serde_json::{Map, Value};
use sqlx::{Executor, PgConnection, PgPool, Postgres, Row};

use super::factory_intake_order_compare::{ArrivalBoard, PhaseKind};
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
    Metrics(MetricsError),
    Registry(RegistryError),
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
            Self::Metrics(error) => write!(f, "{error}"),
            Self::Registry(error) => write!(f, "{error}"),
        }
    }
}

impl From<RegistryError> for MetricsStorageError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

impl From<sqlx::Error> for MetricsStorageError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(error)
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
    board: Option<usize>,
    has_factory_run: bool,
    /// `(integration_id, source_type)` of the origin source; `None` renders as "manual".
    source: Option<(String, String)>,
    stages: Vec<String>,
    stage_history: Vec<HistoryEntry>,
}

/// `boardPhaseOutcomes` (boards/semantics.js): a card on a board that is not installed, at a phase
/// the board does not declare, or in a working phase is Pipeline; a resting phase is Queued; a
/// terminal phase is Completed only at the board's completed phase and Canceled otherwise.
fn board_outcome(board: Option<&ArrivalBoard>, stage: &str) -> PhaseOutcome {
    let Some(kind) = board.and_then(|board| board.phase_kinds.get(stage)) else {
        return PhaseOutcome::Pipeline;
    };
    match kind {
        PhaseKind::Working => PhaseOutcome::Pipeline,
        PhaseKind::Resting => PhaseOutcome::Queued,
        PhaseKind::Terminal => {
            let completed = board.and_then(|board| board.completed_phase.as_deref());
            if completed == Some(stage) {
                PhaseOutcome::Completed
            } else {
                PhaseOutcome::Canceled
            }
        }
    }
}

/// Everything the Overview metrics read, owned. Build with `load_overview_inputs`, then call
/// `overview_metrics` once per window.
#[derive(Debug)]
pub(super) struct OverviewInputs {
    cards: Vec<StoredCard>,
    boards: Vec<ArrivalBoard>,
}

/// Reads the project's cards, sources, and boards in the same scope as the vendor's
/// `listShared` and `boards.load`, after the split-migration guard.
pub(super) async fn load_overview_inputs(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<OverviewInputs, MetricsStorageError> {
    let sources = load_sources(pool, org_id, project_id).await?;
    let boards: Vec<ArrivalBoard> = registry_snapshot(pool, org_id, project_id)
        .await?
        .compile()
        .into_iter()
        .map(|board| board.arrival)
        .collect();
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
        let board_key = board.as_deref().unwrap_or(WORK_BOARD_KEY);
        let board_index = boards
            .iter()
            .position(|candidate| candidate.id == board_key);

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
            board: board_index,
            has_factory_run,
            source: primary.map(|s| (s.integration_id.clone(), s.source_type.clone())),
            stages,
            stage_history,
        });
    }
    Ok(OverviewInputs { cards, boards })
}

impl OverviewInputs {
    /// `computeFactoryMetrics` over the loaded Factory Work cards.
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
        let inputs: Vec<CardInput<'_, Option<usize>>> = self
            .cards
            .iter()
            .zip(&spans)
            .map(|(card, (history, held))| CardInput {
                board: card.board,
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
        Ok(compute_factory_metrics(&inputs, window, |board, stage| {
            board_outcome(board.and_then(|index| self.boards.get(index)), stage)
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
      AND (NOT $3::boolean OR v.applied_migrations::jsonb ?& ARRAY[ \
          'self-review-switch-v1', 'auto-run-switch-v1', \
          'work-phase-runners-v1', 'work-phase-outcomes-v1' \
      ]) \
      AND ($4 OR NOT EXISTS (SELECT 1 FROM factory_boards o \
          WHERE o.org_id = $1 AND o.factory_project_id = $2 AND o.board_key <> 'work')) \
    ORDER BY p.position";

/// The guard of every Work-board read that needs the board migrations applied.
pub(super) async fn require_seeded_work<'c>(
    executor: impl Executor<'c, Database = Postgres>,
    org_id: &str,
    project_id: &str,
) -> Result<(), MetricsStorageError> {
    work_phases_ready(executor, org_id, project_id, true, false).await
}

/// The guard of the activity read, which needs only the stored Work board's completed phase.
/// A project whose first card has non-array `stages` never finishes its board migrations: the
/// migration transaction throws reading that card (`occupiedPhasesOf`, project-boards.js:72-84),
/// and the seed's catch leaves the marker unset (project-boards.js:318-322). The stored Work
/// board still answers, and no board migration moves its terminal phase (work-migrations.js).
pub(super) async fn require_stored_work<'c>(
    executor: impl Executor<'c, Database = Postgres>,
    org_id: &str,
    project_id: &str,
) -> Result<(), MetricsStorageError> {
    work_phases_ready(executor, org_id, project_id, false, false).await
}

/// Only the Work board's seeding matters; other boards in the project are ignored.
pub(super) async fn require_seeded_work_board<'c>(
    executor: impl Executor<'c, Database = Postgres>,
    org_id: &str,
    project_id: &str,
) -> Result<(), MetricsStorageError> {
    work_phases_ready(executor, org_id, project_id, true, true).await
}

async fn work_phases_ready<'c>(
    executor: impl Executor<'c, Database = Postgres>,
    org_id: &str,
    project_id: &str,
    migrated: bool,
    other_boards_allowed: bool,
) -> Result<(), MetricsStorageError> {
    let mut phases = sqlx::query_as::<_, (String, String)>(READY_WORK_PHASES_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(migrated)
        .bind(other_boards_allowed)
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
