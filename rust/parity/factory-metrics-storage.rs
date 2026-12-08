//! Storage read behind the Factory Overview metrics (`GET .../metrics`).
//!
//! Port of the vendor data path: `workItems.ensureReady()` and `listShared()` (cards.js `#join`,
//! base.js `#listWithOps`, `toWorkItem`), `boards.load()`, and `boardPhaseOutcomes`
//! (boards/semantics.js). The arithmetic lives in `factory_metrics`; the route owns the window
//! and the HTTP shape.
//!
//! The native slice uses previously seeded Factory Work boards whose migrations
//! have completed. Stored/custom boards and rows requiring legacy migration
//! or more permissive JavaScript timestamp parsing go through the original.
//!
//! Fidelity notes:
//! - Stage history and stages are parsed only for cards with a factory run, as the vendor filters
//!   before it reads them. Work-item and source linkage is checked for every row, as the vendor's
//!   join does.
//! - Timestamps are epoch milliseconds, floored (JS `Date` precision).

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{Executor, PgConnection, PgPool, Postgres, Row};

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
        }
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
    has_factory_run: bool,
    /// `(integration_id, source_type)` of the origin source; `None` renders as "manual".
    source: Option<(String, String)>,
    stages: Vec<String>,
    stage_history: Vec<HistoryEntry>,
}

fn work_outcome(stage: &str) -> PhaseOutcome {
    match stage {
        "intake" => PhaseOutcome::Queued,
        "done" => PhaseOutcome::Completed,
        "canceled" => PhaseOutcome::Canceled,
        // Includes undeclared phases and legacy Triage.
        _ => PhaseOutcome::Pipeline,
    }
}

/// Everything the Overview metrics read, owned. Build with `load_overview_inputs`, then call
/// `overview_metrics` once per window.
#[derive(Debug)]
pub(super) struct OverviewInputs {
    cards: Vec<StoredCard>,
}

/// Reads the project's cards, sources, and boards in the same scope as the vendor's
/// `listShared` and `boards.load`, after the split-migration guard.
pub(super) async fn load_overview_inputs(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<OverviewInputs, MetricsStorageError> {
    let sources = load_sources(pool, org_id, project_id).await?;
    require_seeded_work(pool, org_id, project_id).await?;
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
        if board.as_deref().is_some_and(|key| key != WORK_BOARD_KEY) {
            return Err(MetricsStorageError::UnsupportedBoard);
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
            stages,
            stage_history,
        });
    }
    Ok(OverviewInputs { cards })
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
        let inputs: Vec<CardInput<'_, ()>> = self
            .cards
            .iter()
            .zip(&spans)
            .map(|(card, (history, held))| CardInput {
                board: (),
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
        Ok(compute_factory_metrics(&inputs, window, |_, stage| {
            work_outcome(stage)
        })?)
    }
}

const LEGACY_TABLE_SQL: &str = "SELECT to_regclass('work_items') IS NOT NULL";

const LATEST_LEGACY_SQL: &str = "SELECT id::text, \
     round(extract(epoch FROM date_trunc('milliseconds', updated_at)) * 1000)::bigint, \
     updated_at::text FROM work_items ORDER BY updated_at DESC, id DESC LIMIT 1";
const MARKER_TABLE_SQL: &str = "SELECT to_regclass('factory_work_item_split_state') IS NOT NULL";
const MARKER_SQL: &str = "SELECT legacy_id, \
     round(extract(epoch FROM date_trunc('milliseconds', legacy_updated_at)) * 1000)::bigint, \
     legacy_updated_at::text FROM factory_work_item_split_state WHERE id = 'work_item_split'";

/// A legacy row's place in `(updated_at, id)` order: its id, its `updated_at` as Postgres text (the
/// keyset cursor), and its epoch milliseconds (the precision of the original's `sameWatermark`,
/// which compares `Date` values).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Watermark {
    pub(super) id: String,
    pub(super) updated_at: String,
    pub(super) epoch_ms: i64,
}

/// The original's `#split` memo (base.js:798-805): `pending` gates every legacy copy path, and
/// `since` is the watermark the last finished pass recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SplitBootState {
    pub(super) pending: bool,
    pub(super) since: Option<Watermark>,
}

/// base.js:260 `sameWatermark`: the same row id at the same millisecond.
fn same_watermark(marker: &Watermark, newest: &Watermark) -> bool {
    marker.id == newest.id && marker.epoch_ms == newest.epoch_ms
}

/// base.js:904-948 `init`'s split decision over facts already read. `marker` is `None` when the
/// marker row is absent and `Some(None)` when its watermark columns are null. A dry run never
/// splits; a missing legacy table or an empty one leaves nothing pending.
pub(super) fn split_boot_state(
    legacy_table: bool,
    newest: Option<&Watermark>,
    marker: Option<Option<Watermark>>,
    dry_run: bool,
) -> SplitBootState {
    if dry_run || !legacy_table {
        return SplitBootState::default();
    }
    let finished = match (newest, &marker) {
        (None, _) => true,
        (Some(newest), Some(Some(watermark))) => same_watermark(watermark, newest),
        (Some(_), _) => false,
    };
    SplitBootState {
        pending: !finished,
        since: marker.flatten(),
    }
}

/// The newest legacy row, in `(updated_at, id)` order.
pub(super) async fn latest_legacy_watermark(
    connection: &mut PgConnection,
) -> Result<Option<Watermark>, sqlx::Error> {
    let row: Option<(String, i64, String)> = sqlx::query_as(LATEST_LEGACY_SQL)
        .fetch_optional(&mut *connection)
        .await?;
    Ok(row.map(|(id, epoch_ms, updated_at)| Watermark {
        id,
        updated_at,
        epoch_ms,
    }))
}

async fn read_marker(
    connection: &mut PgConnection,
) -> Result<Option<Option<Watermark>>, sqlx::Error> {
    let marker_table: bool = sqlx::query_scalar(MARKER_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !marker_table {
        return Ok(None);
    }
    let row: Option<(Option<String>, Option<i64>, Option<String>)> = sqlx::query_as(MARKER_SQL)
        .fetch_optional(&mut *connection)
        .await?;
    Ok(row.map(
        |(id, epoch_ms, updated_at)| match (id, epoch_ms, updated_at) {
            (Some(id), Some(epoch_ms), Some(updated_at)) => Some(Watermark {
                id,
                updated_at,
                epoch_ms,
            }),
            _ => None,
        },
    ))
}

/// Reads the legacy table and the marker, then decides the boot state once (base.js:904-948).
pub(super) async fn read_split_boot_state(
    connection: &mut PgConnection,
    dry_run: bool,
) -> Result<SplitBootState, sqlx::Error> {
    let legacy_table: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !legacy_table {
        return Ok(split_boot_state(false, None, None, dry_run));
    }
    let newest = latest_legacy_watermark(&mut *connection).await?;
    let marker = read_marker(&mut *connection).await?;
    Ok(split_boot_state(true, newest.as_ref(), marker, dry_run))
}

/// The split state memo, owned by the storage instance. Set once at boot by
/// `read_split_boot_state` and replaced when the boot backfill finishes. Copy-on-lookup helpers
/// read it; nothing re-queries per request.
#[derive(Clone, Default)]
pub(crate) struct SplitWindow(Arc<RwLock<SplitBootState>>);

impl SplitWindow {
    fn read(&self) -> RwLockReadGuard<'_, SplitBootState> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn pending(&self) -> bool {
        self.read().pending
    }

    pub(super) fn since(&self) -> Option<Watermark> {
        self.read().since.clone()
    }

    pub(super) fn set(&self, state: SplitBootState) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = state;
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
mod split_boot_tests {
    use super::{SplitBootState, Watermark, split_boot_state};

    fn watermark(id: &str, epoch_ms: i64) -> Watermark {
        Watermark {
            id: id.to_owned(),
            updated_at: String::from("2026-01-01 00:00:00+00"),
            epoch_ms,
        }
    }

    #[test]
    fn absent_marker_with_legacy_rows_is_pending() {
        let newest = watermark("a", 1000);
        let state = split_boot_state(true, Some(&newest), None, false);
        assert_eq!(
            state,
            SplitBootState {
                pending: true,
                since: None
            }
        );
    }

    #[test]
    fn marker_naming_the_newest_row_at_the_same_millisecond_is_finished() {
        let newest = watermark("a", 1000);
        let marker = Some(Some(watermark("a", 1000)));
        let state = split_boot_state(true, Some(&newest), marker, false);
        assert_eq!(
            state,
            SplitBootState {
                pending: false,
                since: Some(watermark("a", 1000))
            }
        );
    }

    #[test]
    fn marker_naming_a_different_row_is_pending_and_keeps_since() {
        let newest = watermark("b", 1000);
        let marker = Some(Some(watermark("a", 1000)));
        let state = split_boot_state(true, Some(&newest), marker, false);
        assert_eq!(
            state,
            SplitBootState {
                pending: true,
                since: Some(watermark("a", 1000))
            }
        );
    }

    #[test]
    fn same_row_at_a_different_millisecond_is_pending() {
        let newest = watermark("a", 2000);
        let marker = Some(Some(watermark("a", 1000)));
        let state = split_boot_state(true, Some(&newest), marker, false);
        assert!(state.pending);
    }

    #[test]
    fn marker_with_null_watermark_is_pending_without_since() {
        let newest = watermark("a", 1000);
        let state = split_boot_state(true, Some(&newest), Some(None), false);
        assert_eq!(
            state,
            SplitBootState {
                pending: true,
                since: None
            }
        );
    }

    #[test]
    fn no_legacy_rows_is_finished_and_keeps_the_marker_since() {
        let marker = Some(Some(watermark("a", 1000)));
        let state = split_boot_state(true, None, marker, false);
        assert_eq!(
            state,
            SplitBootState {
                pending: false,
                since: Some(watermark("a", 1000))
            }
        );
    }

    #[test]
    fn no_legacy_rows_and_no_marker_is_finished_without_since() {
        let state = split_boot_state(true, None, None, false);
        assert_eq!(
            state,
            SplitBootState {
                pending: false,
                since: None
            }
        );
    }

    #[test]
    fn missing_legacy_table_is_not_pending() {
        let newest = watermark("a", 1000);
        let state = split_boot_state(false, Some(&newest), None, false);
        assert_eq!(state, SplitBootState::default());
    }

    #[test]
    fn dry_run_is_never_pending() {
        let newest = watermark("a", 1000);
        let state = split_boot_state(true, Some(&newest), None, true);
        assert_eq!(state, SplitBootState::default());
    }
}
