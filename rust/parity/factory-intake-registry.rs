//! PostgreSQL board registry shared by catalog reads and arrival routing.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use futures_util::StreamExt;
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};

use super::factory_boards::{BoardDefinition, current_exit_tool, current_rule_group};
use super::factory_intake_board_compile::compile;
use super::factory_intake_board_migrations::{
    NEW_PROJECT_SEED_ACTOR, RetiredSettings, migrate, new_project_work_seed, work_seed,
};
use super::factory_intake_order_compare::{ArrivalBoard, PhaseKind};

const WORK: &str = "work";
const REVIEW: &str = "review";
const FACTORY: &str = "factory";
const MIGRATIONS: [(&str, bool); 4] = [
    ("work-phase-runners-v1", true),
    ("self-review-switch-v1", false),
    ("auto-run-switch-v1", false),
    ("work-phase-outcomes-v1", true),
];
pub(super) const REVIEW_PHASES: [(&str, &str, &str); 4] = [
    ("intake", "Intake", "resting"),
    ("review", "Reviewing", "working"),
    ("done", "Done", "terminal"),
    ("canceled", "Canceled", "terminal"),
];

#[derive(Debug, thiserror::Error)]
pub(super) enum RegistryError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("cannot read stored board {board}: {message}")]
    StoredBoard { board: String, message: String },
    #[error("cannot run {key}: {message}")]
    Migration { key: &'static str, message: String },
    #[error("cannot load the board-key collation")]
    Collation,
    #[error("another writer changed the project's board definition")]
    ConcurrentWrite,
}

pub(super) struct RegisteredBoard {
    pub(super) name: String,
    pub(super) arrival: ArrivalBoard,
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    org: &'a str,
    project: &'a str,
}

pub(super) struct StoredBoard {
    id: String,
    pub(super) key: String,
    position: i32,
    pub(super) revision: i32,
    pub(super) created_by: String,
    updated_by: String,
    pub(super) definition: Value,
}

impl StoredBoard {
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn untouched_review(&self) -> bool {
        self.key == REVIEW
            && self.revision == 1
            && self.created_by == FACTORY
            && self.updated_by == FACTORY
            && self.definition["name"] == "Review"
            && self.definition["phases"].as_array().is_some_and(|phases| {
                phases.len() == REVIEW_PHASES.len()
                    && phases
                        .iter()
                        .zip(REVIEW_PHASES)
                        .all(|(phase, (key, name, kind))| {
                            phase["key"] == key && phase["name"] == name && phase["kind"] == kind
                        })
            })
    }
}

#[derive(sqlx::FromRow)]
struct Version {
    version: String,
    seeded_boards: Option<sqlx::types::Json<Vec<String>>>,
    applied_migrations: Option<sqlx::types::Json<Vec<String>>>,
}

impl Version {
    fn work_known(&self) -> bool {
        self.seeded_boards
            .as_ref()
            .is_some_and(|keys| keys.iter().any(|key| key == WORK))
    }

    fn applied(&self) -> &[String] {
        self.applied_migrations
            .as_ref()
            .map_or(&[], |keys| keys.as_slice())
    }

    fn complete(&self) -> bool {
        MIGRATIONS
            .iter()
            .all(|(key, _)| self.applied().iter().any(|applied| applied == key))
    }
}

#[derive(Clone, Copy)]
enum Split {
    Legacy,
    Pending,
    Done,
}

impl Split {
    async fn status(connection: &mut PgConnection) -> Result<Self, sqlx::Error> {
        if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run") {
            return Ok(Self::Legacy);
        }
        let (legacy_table, split_marker): (bool, bool) = sqlx::query_as(
            "SELECT to_regclass('work_items') IS NOT NULL, \
                    to_regclass('factory_work_item_split_state') IS NOT NULL",
        )
        .fetch_one(&mut *connection)
        .await?;
        if !legacy_table {
            return Ok(Self::Done);
        }
        let latest: Option<(String, i64)> = sqlx::query_as(
            "SELECT id::text, floor(extract(epoch FROM updated_at) * 1000)::bigint \
             FROM work_items ORDER BY updated_at DESC, id DESC LIMIT 1",
        )
        .fetch_optional(&mut *connection)
        .await?;
        let Some(latest) = latest else {
            return Ok(Self::Done);
        };
        if !split_marker {
            return Ok(Self::Pending);
        }
        let finished: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM factory_work_item_split_state \
             WHERE id = 'work_item_split' AND legacy_id = $1 \
               AND floor(extract(epoch FROM legacy_updated_at) * 1000)::bigint = $2)",
        )
        .bind(latest.0)
        .bind(latest.1)
        .fetch_one(connection)
        .await?;
        Ok(if finished { Self::Done } else { Self::Pending })
    }

    async fn review_in_use(
        self,
        connection: &mut PgConnection,
        scope: Scope<'_>,
    ) -> Result<bool, sqlx::Error> {
        const OPEN_PLACEMENT: &str = "WHERE org_id = $1 AND factory_project_id = $2 AND board = 'review' \
                 AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(stages::jsonb) stage \
                             WHERE stage NOT IN ('done', 'canceled') OR stage IS NULL)";
        let tables: &[&str] = match self {
            Self::Legacy => &["work_items"],
            Self::Pending => &["factory_board_items", "work_items"],
            Self::Done => &["factory_board_items"],
        };
        for table in tables {
            let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} {OPEN_PLACEMENT})");
            if sqlx::query_scalar::<_, bool>(&sql)
                .bind(scope.org)
                .bind(scope.project)
                .fetch_one(&mut *connection)
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn occupied_phases(
        self,
        connection: &mut PgConnection,
        scope: Scope<'_>,
        review_in_use: bool,
    ) -> Result<Option<HashMap<String, HashSet<String>>>, sqlx::Error> {
        let query = match self {
            Self::Pending => return Ok(None),
            Self::Legacy => {
                "SELECT board, stages FROM work_items WHERE org_id = $1 AND factory_project_id = $2"
            }
            Self::Done => {
                "SELECT board, stages FROM factory_board_items WHERE org_id = $1 AND factory_project_id = $2"
            }
        };
        let rows: Vec<(Option<String>, sqlx::types::Json<Vec<String>>)> = sqlx::query_as(query)
            .bind(scope.org)
            .bind(scope.project)
            .fetch_all(connection)
            .await?;
        let mut occupied = HashMap::<_, HashSet<_>>::new();
        for (board, sqlx::types::Json(stages)) in rows {
            let legacy_review = board.as_deref() == Some(REVIEW) && !review_in_use;
            let destination = if legacy_review {
                WORK.to_owned()
            } else {
                board.unwrap_or_else(|| WORK.to_owned())
            };
            let phases = occupied.entry(destination).or_default();
            phases.extend(stages.into_iter().map(|stage| {
                if legacy_review && stage == REVIEW {
                    "pr-review".to_owned()
                } else {
                    stage
                }
            }));
        }
        Ok(Some(occupied))
    }
}

pub(super) struct RegistrySnapshot {
    pub(super) work: Option<StoredBoard>,
    pub(super) retired_review_in_use: bool,
    pub(super) stored: Vec<StoredBoard>,
    pub(super) prepared: bool,
}

impl RegistrySnapshot {
    /// A project can own the Review key even if its definition fails compilation.
    pub(super) fn keeps_review_placements(&self) -> bool {
        self.retired_review_in_use || self.stored.iter().any(|board| board.key == REVIEW)
    }

    /// Each compiled board's working-phase roles, as `boards.load` answers `roleForPhase`.
    pub(super) fn phase_roles(&self) -> HashMap<String, HashMap<String, String>> {
        let mut roles: HashMap<String, HashMap<String, String>> = self
            .work
            .iter()
            .chain(self.stored.iter())
            .filter_map(|board| {
                let compiled = compile(&board.definition)?;
                Some((board.key.clone(), compiled.roles.into_iter().collect()))
            })
            .collect();
        if self.retired_review_in_use {
            roles.insert(
                REVIEW.to_owned(),
                HashMap::from([("review".to_owned(), "review".to_owned())]),
            );
        }
        roles
    }

    pub(super) fn compile(self) -> Vec<RegisteredBoard> {
        let mut result = Vec::with_capacity(
            self.stored.len()
                + usize::from(self.work.is_some())
                + usize::from(self.retired_review_in_use),
        );
        if let Some(board) = self.work.and_then(compile_board) {
            result.push(board);
        }
        if self.retired_review_in_use {
            result.push(RegisteredBoard {
                name: "Review".to_owned(),
                arrival: ArrivalBoard {
                    id: REVIEW.to_owned(),
                    initial_phase: "intake".to_owned(),
                    phase_kinds: REVIEW_PHASES
                        .into_iter()
                        .filter_map(|(key, _, kind)| Some((key.to_owned(), phase_kind(kind)?)))
                        .collect(),
                    build: None,
                    pull_request_review: Some(REVIEW.to_owned()),
                    completed_phase: Some("done".to_owned()),
                },
            });
        }
        result.extend(self.stored.into_iter().filter_map(compile_board));
        result
    }
}

pub(super) async fn registry_snapshot(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<RegistrySnapshot, RegistryError> {
    let scope = Scope { org, project };
    let mut connection = pool.acquire().await?;
    let split = Split::status(&mut connection).await?;
    let marker = version_row(&mut connection, scope).await?;
    let mut prepared = true;
    if !marker
        .as_ref()
        .is_some_and(|current| current.work_known() && current.complete())
    {
        drop(connection);
        // The original logs a failed seed/migration and compiles the rows still available.
        if let Err(error) = prepare(pool, scope, split, marker).await {
            prepared = false;
            eprintln!("Could not prepare stored boards for project {project}: {error}");
        }
        connection = pool.acquire().await?;
    }
    snapshot(&mut connection, scope, split, prepared).await
}

/// A run refusal may read an already prepared registry but may not migrate it.
pub(super) async fn ready_registry_snapshot(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<Option<RegistrySnapshot>, RegistryError> {
    let scope = Scope { org, project };
    if !version_row(connection, scope)
        .await?
        .is_some_and(|current| current.work_known() && current.complete())
    {
        return Ok(None);
    }
    let split = Split::status(connection).await?;
    snapshot(connection, scope, split, true).await.map(Some)
}
/// Whether cards stored on `review` stay there (base.js `reviewBoardInUse`), read on the caller's connection so a
/// transaction sees its own locks. Does not seed or migrate; callers hold a prepared project.
pub(super) async fn review_placements_kept(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, RegistryError> {
    let scope = Scope { org, project };
    let split = Split::status(connection).await?;
    Ok(snapshot(connection, scope, split, true)
        .await?
        .keeps_review_placements())
}

/// Whether a project's stored Review placements stay on Review, read without preparing its
/// registry: an unprepared project has no board of its own under the key yet.
pub(super) async fn keeps_review_placements(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, RegistryError> {
    if let Some(snapshot) = ready_registry_snapshot(connection, org, project).await? {
        return Ok(snapshot.keeps_review_placements());
    }
    let split = Split::status(connection).await?;
    Ok(split
        .review_in_use(connection, Scope { org, project })
        .await?)
}

async fn snapshot(
    connection: &mut PgConnection,
    scope: Scope<'_>,
    split: Split,
    prepared: bool,
) -> Result<RegistrySnapshot, RegistryError> {
    let mut boards = load_boards(connection, scope, None).await?;
    let own_review = boards
        .iter()
        .any(|board| board.key == REVIEW && !board.untouched_review());
    let retired_review_in_use = !own_review && split.review_in_use(connection, scope).await?;
    let work = boards
        .iter()
        .position(|board| board.key == WORK)
        .map(|index| boards.remove(index));
    boards.retain(|board| !board.untouched_review());
    Ok(RegistrySnapshot {
        work,
        retired_review_in_use,
        stored: boards,
        prepared,
    })
}

/// Whether cards stored on `review` stay there (`reviewBoardInUse`, base.js:825-835): the project
/// stores a board of its own under the key (`ownReviewBoard`, project-boards.js:24-42), or the
/// retired Review board still holds an open card (`readReviewBoardInUse`, legacy-review.js:21-54).
pub(super) async fn review_board_in_use(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, RegistryError> {
    let scope = Scope { org, project };
    if load_boards(connection, scope, Some(REVIEW))
        .await?
        .iter()
        .any(|board| !board.untouched_review())
    {
        return Ok(true);
    }
    let split = Split::status(connection).await?;
    Ok(split.review_in_use(connection, scope).await?)
}

/// Reads Work without seeding or migrating; the caller has checked the project is ready.
pub(super) async fn load_work_board(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<Option<StoredBoard>, RegistryError> {
    Ok(load_boards(connection, Scope { org, project }, Some(WORK))
        .await?
        .pop())
}

/// The stored Review row the registry hides while it is the untouched seed. Detail still returns it.
pub(super) async fn hidden_review_board(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Option<StoredBoard>, RegistryError> {
    let mut connection = pool.acquire().await?;
    Ok(
        load_boards(&mut connection, Scope { org, project }, Some(REVIEW))
            .await?
            .pop()
            .filter(StoredBoard::untouched_review),
    )
}

/// Insert an ordinary custom definition after registry preparation. Only the scoped board-key
/// conflict is a duplicate; a later phase or version failure rolls the entire write back.
pub(super) async fn create_custom_board(
    pool: &PgPool,
    org: &str,
    project: &str,
    actor: &str,
    board: &BoardDefinition,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let created = insert_custom_board(&mut tx, org, project, actor, board).await?;
    tx.commit().await?;
    Ok(created)
}

/// The insert half of {@link create_custom_board}, for callers that write more in the same
/// transaction.
pub(super) async fn insert_custom_board(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    actor: &str,
    board: &BoardDefinition,
) -> Result<bool, sqlx::Error> {
    let inserted = sqlx::query(
        "INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, \
             description, position, revision, created_by, created_at, updated_by, updated_at) \
         SELECT gen_random_uuid(), $1, $2, $3, $4, $5, GREATEST(MAX(position), -1) + 1, \
             1, $6, date_trunc('milliseconds', statement_timestamp()), $6, \
             date_trunc('milliseconds', statement_timestamp()) \
         FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2 \
         ON CONFLICT (org_id, factory_project_id, board_key) DO NOTHING",
    )
    .bind(org)
    .bind(project)
    .bind(&board.key)
    .bind(&board.name)
    .bind(&board.description)
    .bind(actor)
    .execute(&mut *connection)
    .await?;
    let created = inserted.rows_affected() == 1;
    if created {
        insert_phases(
            connection,
            Scope { org, project },
            &board.key,
            &board.phases,
        )
        .await?;
        bump_definition_version(connection, org, project).await?;
    }
    Ok(created)
}

/// Acquires the scoped board row before loading its phase definition. All native board
/// definition writers take the same row lock before replacing or deleting these phases.
pub(super) async fn lock_board_definition(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    key: &str,
) -> Result<Option<StoredBoard>, RegistryError> {
    let found = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM factory_boards \
         WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3 FOR UPDATE",
    )
    .bind(org)
    .bind(project)
    .bind(key)
    .fetch_optional(&mut *connection)
    .await?;
    if found.is_none() {
        return Ok(None);
    }
    Ok(load_boards(connection, Scope { org, project }, Some(key))
        .await?
        .pop())
}

/// Replaces a locked board in place and invalidates its project's definition cache.
pub(super) async fn replace_locked_board(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    actor: &str,
    board: &BoardDefinition,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_boards SET name = $4, description = $5, updated_by = $6, \
         revision = revision + 1, updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3",
    )
    .bind(org)
    .bind(project)
    .bind(&board.key)
    .bind(&board.name)
    .bind(&board.description)
    .bind(actor)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "DELETE FROM factory_board_phases \
         WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3",
    )
    .bind(org)
    .bind(project)
    .bind(&board.key)
    .execute(&mut *connection)
    .await?;
    insert_phases(
        connection,
        Scope { org, project },
        &board.key,
        &board.phases,
    )
    .await?;
    bump_definition_version(connection, org, project).await
}

pub(super) async fn bump_definition_version(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_board_definition_versions \
             (id, org_id, factory_project_id, version, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, \
             date_trunc('milliseconds', statement_timestamp())) \
         ON CONFLICT (org_id, factory_project_id) DO UPDATE \
         SET version = EXCLUDED.version, updated_at = EXCLUDED.updated_at",
    )
    .bind(org)
    .bind(project)
    .execute(connection)
    .await?;
    Ok(())
}

pub(super) async fn registry(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Vec<RegisteredBoard>, RegistryError> {
    Ok(registry_snapshot(pool, org, project).await?.compile())
}

/// Startup preload: stores and migrates every project's boards before the first request, as
/// Mastra Factory's `projectBoards.preload()` does. Failures are logged and the boards load on
/// first use, so startup never aborts here.
pub(crate) async fn preload(pool: &PgPool) {
    const PRELOAD_CONCURRENCY: usize = 8;
    let projects: Vec<(String, String)> = match sqlx::query_as(
        "SELECT org_id, id::text FROM factory_projects ORDER BY updated_at DESC",
    )
    .fetch_all(pool)
    .await
    {
        Ok(projects) => projects,
        Err(error) => {
            eprintln!(
                "loading project boards at startup failed; each project loads on first use: {error}"
            );
            return;
        }
    };
    futures_util::stream::iter(projects)
        .for_each_concurrent(PRELOAD_CONCURRENCY, |(org, project)| async move {
            if let Err(error) = registry_snapshot(pool, &org, &project).await {
                eprintln!("Boards for project {project} did not load at startup; they load on first use: {error}");
            }
        })
        .await;
}

fn phase_kind(kind: &str) -> Option<PhaseKind> {
    match kind {
        "resting" => Some(PhaseKind::Resting),
        "working" => Some(PhaseKind::Working),
        "terminal" => Some(PhaseKind::Terminal),
        _ => None,
    }
}

fn compile_board(board: StoredBoard) -> Option<RegisteredBoard> {
    let compiled = compile(&board.definition)?;
    let completed_phase = completed_phase(&board.key, &compiled.phases);
    Some(RegisteredBoard {
        name: board.definition["name"].as_str()?.to_owned(),
        arrival: ArrivalBoard {
            id: board.key,
            initial_phase: compiled.initial_phase,
            phase_kinds: compiled
                .phases
                .into_iter()
                .filter_map(|(key, kind)| Some((key, phase_kind(&kind)?)))
                .collect(),
            build: compiled.build_phase,
            pull_request_review: compiled.pr_review_phase,
            completed_phase,
        },
    })
}

/// `boardPhaseOutcomes`' completed phase: the work board's `sourceClosed.completed`, which the
/// vendor applies only when its `done` and `canceled` phases are both terminal, else the first
/// terminal phase in declared order.
fn completed_phase(key: &str, phases: &[(String, String)]) -> Option<String> {
    let terminal = |wanted: &str| {
        phases
            .iter()
            .any(|(phase, kind)| phase == wanted && kind == "terminal")
    };
    if key == WORK && terminal("done") && terminal("canceled") {
        return Some("done".to_owned());
    }
    phases
        .iter()
        .find(|(_, kind)| kind == "terminal")
        .map(|(phase, _)| phase.clone())
}

async fn prepare(
    pool: &PgPool,
    scope: Scope<'_>,
    split: Split,
    before: Option<Version>,
) -> Result<(), RegistryError> {
    if before.is_none() {
        ensure_version_row(pool, scope).await?;
    }
    if !before.as_ref().is_some_and(Version::work_known) {
        retry_concurrent(|| seed_work(pool, scope, false)).await?;
    }
    if !before.as_ref().is_some_and(Version::complete) {
        // Old rows without a marker get the Work rewrites; a previously kept marker that
        // didn't include Work means there is no old seeded Work to rewrite.
        let migrate_work = before
            .as_ref()
            .is_none_or(|marker| marker.seeded_boards.is_none() || marker.work_known());
        retry_concurrent(|| apply_migrations(pool, scope, split, migrate_work)).await?;
    }
    Ok(())
}

async fn ensure_version_row(pool: &PgPool, scope: Scope<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_board_definition_versions \
         (id, org_id, factory_project_id, version, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, now()) \
         ON CONFLICT (org_id, factory_project_id) DO NOTHING",
    )
    .bind(scope.org)
    .bind(scope.project)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn seed_new_project(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<(), RegistryError> {
    let scope = Scope { org, project };
    ensure_version_row(pool, scope).await?;
    retry_concurrent(|| seed_work(pool, scope, true)).await?;
    let split = {
        let mut connection = pool.acquire().await?;
        Split::status(&mut connection).await?
    };
    retry_concurrent(|| apply_migrations(pool, scope, split, true)).await
}

async fn retry_concurrent<Fut: Future<Output = Result<(), RegistryError>>>(
    mut write: impl FnMut() -> Fut,
) -> Result<(), RegistryError> {
    for _ in 0..2 {
        match write().await {
            Err(RegistryError::ConcurrentWrite) => continue,
            result => return result,
        }
    }
    write().await
}

async fn version_row(
    connection: &mut PgConnection,
    scope: Scope<'_>,
) -> Result<Option<Version>, sqlx::Error> {
    sqlx::query_as("SELECT version, seeded_boards, applied_migrations \
                    FROM factory_board_definition_versions WHERE org_id = $1 AND factory_project_id = $2")
        .bind(scope.org).bind(scope.project).fetch_optional(connection).await
}

/// Unlike metrics, reading a Work definition does not require an unedited board
/// or a project with no custom boards. It does require the stored migrations.
pub(super) async fn work_definition_ready(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    Ok(version_row(&mut connection, Scope { org, project })
        .await?
        .is_some_and(|marker| marker.work_known() && marker.complete()))
}

async fn seed_work(
    pool: &PgPool,
    scope: Scope<'_>,
    new_project: bool,
) -> Result<(), RegistryError> {
    let mut transaction = pool.begin().await?;
    let marker = version_row(&mut transaction, scope)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    if !marker.work_known() {
        let present: Vec<String> = sqlx::query_scalar(
            "SELECT board_key FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2",
        )
        .bind(scope.org)
        .bind(scope.project)
        .fetch_all(&mut *transaction)
        .await?;
        if present.is_empty() {
            let (seed, actor) = if new_project {
                (new_project_work_seed(), NEW_PROJECT_SEED_ACTOR)
            } else {
                (work_seed(), FACTORY)
            };
            let inserted = sqlx::query("INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, \
                    description, position, revision, created_by, created_at, updated_by, updated_at) \
                    VALUES (gen_random_uuid(), $1, $2, 'work', $3, $4, 0, 1, $5, now(), $5, now()) \
                    ON CONFLICT (org_id, factory_project_id, board_key) DO NOTHING")
                .bind(scope.org).bind(scope.project)
                .bind(seed["name"].as_str()).bind(seed["description"].as_str()).bind(actor)
                .execute(&mut *transaction).await?;
            if inserted.rows_affected() != 1 {
                return Err(RegistryError::ConcurrentWrite);
            }
            insert_phases(&mut transaction, scope, WORK, &seed["phases"]).await?;
        }
        let mut seeded = marker.seeded_boards.map_or(present, |keys| keys.0);
        if !seeded.iter().any(|key| key == WORK) {
            seeded.push(WORK.to_owned());
        }
        let updated = sqlx::query(
            "UPDATE factory_board_definition_versions SET seeded_boards = $3, \
                     version = gen_random_uuid()::text, updated_at = now() \
                     WHERE org_id = $1 AND factory_project_id = $2 AND version = $4",
        )
        .bind(scope.org)
        .bind(scope.project)
        .bind(sqlx::types::Json(seeded))
        .bind(&marker.version)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(RegistryError::ConcurrentWrite);
        }
    }
    transaction.commit().await?;
    Ok(())
}

async fn apply_migrations(
    pool: &PgPool,
    scope: Scope<'_>,
    split: Split,
    migrate_work: bool,
) -> Result<(), RegistryError> {
    let mut tx = pool.begin().await?;
    let marker = version_row(&mut tx, scope)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    if marker.complete() {
        tx.commit().await?;
        return Ok(());
    }
    let mut boards = load_boards(&mut tx, scope, None).await?;
    let settings: Option<(bool, bool)> = sqlx::query_as(
        "SELECT COALESCE(self_review_enabled, false), COALESCE(auto_run_enabled, false) \
         FROM factory_projects WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(scope.org)
    .bind(scope.project)
    .fetch_optional(&mut *tx)
    .await?;
    let occupied = if settings.is_some() && !boards.is_empty() {
        let review = boards
            .iter()
            .any(|board| board.key == REVIEW && !board.untouched_review())
            || split.review_in_use(&mut tx, scope).await?;
        split.occupied_phases(&mut tx, scope, review).await?
    } else {
        None
    };
    let empty = HashSet::new();
    let mut applied = marker
        .applied_migrations
        .map_or_else(Vec::new, |keys| keys.0);
    let mut changed = false;
    for (migration, work_only) in MIGRATIONS {
        if applied.iter().any(|key| key == migration) {
            continue;
        }
        for board in boards
            .iter_mut()
            .filter(|board| !work_only || (migrate_work && board.key == WORK))
        {
            let settings =
                settings.map(|(self_review_enabled, auto_run_enabled)| RetiredSettings {
                    self_review_enabled,
                    auto_run_enabled,
                    occupied_phases: occupied
                        .as_ref()
                        .map(|phases| phases.get(&board.key).unwrap_or(&empty)),
                });
            let rewritten =
                migrate(migration, &mut board.definition, settings).map_err(|error| {
                    RegistryError::Migration {
                        key: migration,
                        message: error.to_string(),
                    }
                })?;
            if rewritten {
                rewrite_board(&mut tx, scope, board).await?;
                changed = true;
            }
        }
        applied.push(migration.to_owned());
    }
    let updated = sqlx::query("UPDATE factory_board_definition_versions SET applied_migrations = $3, \
                 version = CASE WHEN $4 THEN gen_random_uuid()::text ELSE version END, updated_at = now() \
                 WHERE org_id = $1 AND factory_project_id = $2 AND version = $5")
        .bind(scope.org).bind(scope.project).bind(sqlx::types::Json(applied)).bind(changed)
        .bind(&marker.version).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Err(RegistryError::ConcurrentWrite);
    }
    tx.commit().await?;
    Ok(())
}

async fn rewrite_board(
    connection: &mut PgConnection,
    scope: Scope<'_>,
    board: &mut StoredBoard,
) -> Result<(), RegistryError> {
    let revision: i32 = sqlx::query_scalar(
        "UPDATE factory_boards SET revision = revision + 1, updated_by = 'factory', updated_at = now(), \
             name = $3, description = $4 WHERE id = $1::uuid AND revision = $2 RETURNING revision",
    ).bind(&board.id).bind(board.revision).bind(board.definition["name"].as_str())
        .bind(board.definition["description"].as_str()).fetch_optional(&mut *connection).await?
        .ok_or(RegistryError::ConcurrentWrite)?;
    sqlx::query("DELETE FROM factory_board_phases WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3")
        .bind(scope.org).bind(scope.project).bind(&board.key).execute(&mut *connection).await?;
    insert_phases(connection, scope, &board.key, &board.definition["phases"]).await?;
    board.revision = revision;
    board.updated_by = FACTORY.to_owned();
    Ok(())
}

async fn insert_phases(
    connection: &mut PgConnection,
    scope: Scope<'_>,
    board: &str,
    phases: impl Serialize + Send + Sync,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO factory_board_phases \
         (id, org_id, factory_project_id, board_key, phase_key, position, name, description, kind, runner, \
          next_phases, auto_start, auto_start_when, exit_tool, tools, outcomes) \
         SELECT gen_random_uuid(), $1, $2, $3, phase->>'key', (pos - 1)::int, phase->>'name', \
          phase->>'description', phase->>'kind', NULLIF(phase->'runner', 'null'), NULLIF(phase->'nextPhases', 'null'), \
          COALESCE((phase->>'autoStart')::bool, false), NULLIF(phase->'autoStartWhen', 'null'), \
          NULLIF(phase->'exitTool', 'null'), CASE WHEN phase->'tools' <> '[]' THEN NULLIF(phase->'tools', 'null') END, \
          CASE WHEN phase->'outcomes' <> '[]' THEN NULLIF(phase->'outcomes', 'null') END \
         FROM jsonb_array_elements($4::jsonb) WITH ORDINALITY AS rows(phase, pos)")
        .bind(scope.org).bind(scope.project).bind(board).bind(sqlx::types::Json(phases))
        .execute(connection).await?;
    Ok(())
}

async fn load_boards(
    connection: &mut PgConnection,
    scope: Scope<'_>,
    key: Option<&str>,
) -> Result<Vec<StoredBoard>, RegistryError> {
    let rows = sqlx::query("SELECT b.id::text AS id, b.board_key, b.position, b.revision, b.created_by, b.updated_by, \
         jsonb_build_object('key', b.board_key, 'name', b.name, 'description', b.description, 'phases', \
             coalesce(p.phases, '[]')) AS definition \
         FROM factory_boards b LEFT JOIN LATERAL (SELECT jsonb_agg(jsonb_build_object( \
            'key', phase_key, 'name', name, 'description', description, 'kind', kind, 'runner', runner, \
            'nextPhases', next_phases, 'autoStart', auto_start, 'autoStartWhen', auto_start_when, \
            'exitTool', exit_tool, 'tools', tools, 'outcomes', outcomes) ORDER BY position) AS phases \
          FROM factory_board_phases WHERE org_id = $1 AND factory_project_id = $2 AND board_key = b.board_key) p ON true \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND ($3::text IS NULL OR b.board_key = $3)")
        .bind(scope.org).bind(scope.project).bind(key).fetch_all(connection).await?;
    let mut boards = rows
        .into_iter()
        .map(|row| {
            let mut definition: Value = row.try_get("definition")?;
            let key: String = row.try_get("board_key")?;
            let invalid_rule = |message| RegistryError::StoredBoard {
                board: key.clone(),
                message,
            };
            if let Some(phases) = definition["phases"].as_array_mut() {
                for phase in phases {
                    phase["autoStartWhen"] =
                        current_rule_group(std::mem::take(&mut phase["autoStartWhen"]))
                            .map_err(invalid_rule)?;
                    phase["exitTool"] = current_exit_tool(std::mem::take(&mut phase["exitTool"]))
                        .map_err(invalid_rule)?;
                }
            }
            Ok(StoredBoard {
                id: row.try_get("id")?,
                key,
                definition,
                position: row.try_get("position")?,
                revision: row.try_get("revision")?,
                created_by: row.try_get("created_by")?,
                updated_by: row.try_get("updated_by")?,
            })
        })
        .collect::<Result<Vec<_>, RegistryError>>()?;
    static COLLATOR: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
    let collation = COLLATOR
        .get_or_init(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok())
        .as_ref()
        .ok_or(RegistryError::Collation)?;
    boards.sort_by(|left, right| {
        left.position
            .cmp(&right.position)
            .then_with(|| collation.compare(&left.key, &right.key))
    });
    Ok(boards)
}
