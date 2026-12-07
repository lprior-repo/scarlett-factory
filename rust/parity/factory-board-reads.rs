//! Project board catalog and stored definition reads.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_board_compile_errors::{Problem, first_error};
use super::factory_boards::{
    BoardDefinition, BoardGet, BoardProjection, BoardReadError, BoardSource, FACTORY_SKILL_NAMES,
    PhaseProjection, SkillEnv, WORK_BOARD_KEY, read_board, skill_problems, stored_next_phases,
    valid_board_key, work_code_problems,
};
use super::factory_intake_board_compile::{compile, phase_order_key};
use super::factory_intake_registry::{
    REVIEW_PHASES, RegistryError, StoredBoard, hidden_review_board, registry_snapshot,
    work_definition_ready,
};
use super::factory_metrics_storage::split_migration_pending;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::factory_skill_originals::resolve_local_root;
use super::factory_starter_counts::{self, Board, Phase};

/// Work's `sourceClosed` (boards/work.js): a completed source moves to `done`, a closed one to
/// `canceled`.
const WORK_COMPLETED: &str = "done";
const WORK_CANCELED: &str = "canceled";
const REVIEW_BOARD_KEY: &str = "review";
const REVIEW_CONTEXT: &str = "review";
const CODE_AGENT_ID: &str = "code-agent";
const TOOL_REVIEW_SOURCE: &str = "factory_review_source";
const TOOL_RECORD_VERDICT: &str = "factory_record_review_verdict";

/// A `review` card whose stages are not all finished keeps the legacy review board in use.
const REVIEW_IN_USE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_board_items b \
     WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = $3 \
     AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(to_jsonb(b.stages)) AS s(stage) \
     WHERE s.stage NOT IN ('done', 'canceled')))";

/// Why the front door gives this read to the reference server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateReason {
    /// A legacy `work_items` row the vendor's `ensureReady` copies first.
    SplitMigrationPending,
    /// The project has no Work row; the vendor's `describe()` writes it on this read.
    WorkNotSeeded,
    /// The Work registry has not yet finished seeding and migrating.
    WorkNotReady,
    /// The narrow Work definition read does not model these problems.
    BoardProblems,
    /// The registry couldn't finish seeding or migrating the project.
    RegistryNotReady,
    /// A stored row this slice cannot project the way the vendor does.
    UnsupportedRow(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum BoardRead {
    Native(Value),
    /// 404 `Project not found`: the id is not a UUID, or no such project in the org.
    ProjectNotFound,
    /// 404 response returned by the board detail route.
    BoardNotFound(Value),
    Delegate(DelegateReason),
}

#[derive(Debug, thiserror::Error)]
pub enum BoardCatalogError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Board(#[from] BoardReadError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
}

/// Reads the project catalog or one of its stored definitions.
pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: Option<&str>,
) -> Result<BoardRead, BoardCatalogError> {
    match board_key {
        None => catalog(pool, org_id, project_id).await,
        Some(WORK_BOARD_KEY) => work_detail(pool, org_id, project_id).await,
        Some(key) => custom_detail(pool, org_id, project_id, key).await,
    }
}

async fn work_detail(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<BoardRead, BoardCatalogError> {
    let skills = BTreeSet::new();
    let env = SkillEnv {
        project_skills: &skills,
        local_skill_exists: &|_| false,
    };
    let mut get = read_board(pool, org_id, project_id, WORK_BOARD_KEY, &env).await?;
    if matches!(get, BoardGet::WorkNotSeeded) {
        // The original's describe() seeds a missing Work row, then reads it.
        if !registry_snapshot(pool, org_id, project_id).await?.prepared {
            return Ok(delegate(DelegateReason::RegistryNotReady));
        }
        get = read_board(pool, org_id, project_id, WORK_BOARD_KEY, &env).await?;
    }
    let board = match get {
        BoardGet::Found(board) => board,
        BoardGet::InvalidProjectId | BoardGet::ProjectNotFound => {
            return Ok(BoardRead::ProjectNotFound);
        }
        BoardGet::WorkNotSeeded => return Ok(delegate(DelegateReason::WorkNotSeeded)),
        BoardGet::InvalidBoardKey | BoardGet::BoardNotFound => {
            return Ok(delegate(unsupported("the Work board key was refused")));
        }
    };
    if split_migration_pending(pool, org_id, project_id).await? {
        return Ok(delegate(DelegateReason::SplitMigrationPending));
    }
    if !work_definition_ready(pool, org_id, project_id).await? {
        return Ok(delegate(DelegateReason::WorkNotReady));
    }
    if !board.problems.is_empty() {
        return Ok(delegate(DelegateReason::BoardProblems));
    }
    Ok(BoardRead::Native(detail_response(&board, true)))
}

/// The detail envelope shared by stored board reads and writes.
pub(super) fn detail_response(board: &BoardProjection, can_edit: bool) -> Value {
    json!({"board": board.to_json(), "canEdit": can_edit})
}

async fn custom_detail(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    board_key: &str,
) -> Result<BoardRead, BoardCatalogError> {
    if !is_uuid(project_id) || !project_exists(pool, org_id, project_id).await? {
        return Ok(BoardRead::ProjectNotFound);
    }
    if !valid_board_key(board_key) {
        return Ok(BoardRead::BoardNotFound(
            json!({"error": "board_not_found"}),
        ));
    }
    if split_requires_original(pool, org_id, project_id).await? {
        return Ok(delegate(DelegateReason::SplitMigrationPending));
    }
    let snapshot = registry_snapshot(pool, org_id, project_id).await?;
    if !snapshot.prepared {
        return Ok(delegate(DelegateReason::RegistryNotReady));
    }
    let review_in_use = snapshot.retired_review_in_use;
    let Some(stored) = snapshot
        .stored
        .into_iter()
        .find(|board| board.key == board_key)
    else {
        if board_key == REVIEW_BOARD_KEY {
            // The registry hides an untouched Review seed; the original still returns its stored row.
            if let Some(hidden) = hidden_review_board(pool, org_id, project_id).await? {
                return hidden_review_detail(hidden, review_in_use);
            }
        }
        return Ok(BoardRead::BoardNotFound(json!({
            "error": "board_not_found",
            "message": format!("Board \"{board_key}\" does not exist.")
        })));
    };
    let revision = stored.revision;
    let board = match BoardDefinition::from_stored(&stored) {
        Ok(board) => board,
        Err(StoredRefusal::Problem(message)) => {
            return Ok(BoardRead::Native(refused_detail(&stored, message)));
        }
        Err(refusal) => return Ok(delegate(refusal.into_delegate())),
    };
    let problems = stored_skill_problems(pool, org_id, project_id, &board).await?;
    Ok(BoardRead::Native(detail_response(
        &BoardProjection {
            key: board.key,
            name: board.name,
            description: board.description,
            phases: board.phases,
            revision,
            source: BoardSource::Stored,
            code_behaviour: None,
            problems,
        },
        true,
    )))
}

/// The untouched Review seed the registry hides. The original's detail returns its stored row with
/// no problems: its definition is builtin while the retired Review board is in use.
fn hidden_review_detail(
    stored: StoredBoard,
    review_in_use: bool,
) -> Result<BoardRead, BoardCatalogError> {
    let revision = stored.revision;
    let board = match BoardDefinition::from_stored(&stored) {
        Ok(board) => board,
        Err(refusal) => return Ok(delegate(refusal.into_delegate())),
    };
    Ok(BoardRead::Native(detail_response(
        &BoardProjection {
            key: board.key,
            name: board.name,
            description: board.description,
            phases: board.phases,
            revision,
            source: if review_in_use {
                BoardSource::Builtin
            } else {
                BoardSource::Stored
            },
            code_behaviour: None,
            problems: Vec::new(),
        },
        true,
    )))
}

pub(super) async fn stored_skill_problems<'c>(
    connection: impl sqlx::Executor<'c, Database = sqlx::Postgres>,
    org: &str,
    project: &str,
    board: &BoardDefinition,
) -> Result<Vec<String>, sqlx::Error> {
    let skills = BoardSkills::load(connection, org, project, &board.phases).await?;
    let exists = |name: &str| skills.local_skill_exists(name);
    let mut ordered: Vec<_> = board.phases.iter().collect();
    ordered.sort_by_key(|phase| phase_order_key(&phase.key));
    Ok(skill_problems(&board.key, ordered, &skills.env(&exists)))
}

pub(super) async fn split_requires_original(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run") {
        return Ok(true);
    }
    split_migration_pending(pool, org, project).await
}

#[derive(Default)]
struct BoardSkills {
    names: BTreeSet<String>,
    local_root: Option<PathBuf>,
}

impl BoardSkills {
    async fn load<'a, 'c>(
        connection: impl sqlx::Executor<'c, Database = sqlx::Postgres>,
        org: &str,
        project: &str,
        phases: impl IntoIterator<Item = &'a PhaseProjection>,
    ) -> Result<Self, sqlx::Error> {
        let needs_lookup = phases
            .into_iter()
            .filter(|phase| phase.kind == "working")
            .filter_map(|phase| phase.runner.get("skill").and_then(Value::as_str))
            .any(|skill| !skill.is_empty() && !FACTORY_SKILL_NAMES.contains(&skill));
        if !needs_lookup {
            return Ok(Self::default());
        }
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT skill_name FROM factory_skill_overrides \
             WHERE org_id = $1 AND factory_project_id = $2 AND kind = 'created'",
        )
        .bind(org)
        .bind(project)
        .fetch_all(connection)
        .await?;
        Ok(Self {
            names: names.into_iter().collect(),
            local_root: std::env::current_dir()
                .ok()
                .and_then(|cwd| resolve_local_root(&cwd)),
        })
    }

    fn local_skill_exists(&self, name: &str) -> bool {
        self.local_root
            .as_ref()
            .is_some_and(|root| root.join(name).join("SKILL.md").exists())
    }

    fn env<'a>(&'a self, exists: &'a (dyn Fn(&str) -> bool + Sync)) -> SkillEnv<'a> {
        SkillEnv {
            project_skills: &self.names,
            local_skill_exists: exists,
        }
    }
}

fn delegate(reason: DelegateReason) -> BoardRead {
    BoardRead::Delegate(reason)
}

fn unsupported(reason: impl Into<String>) -> DelegateReason {
    DelegateReason::UnsupportedRow(reason.into())
}

/// Why a stored row does not become a board here: the original's problem text, or a row this read
/// does not model, which the reference server answers.
enum StoredRefusal {
    Problem(String),
    Unsupported(DelegateReason),
}

impl StoredRefusal {
    /// Problem texts are reported natively where they are rendered; any other caller hands the
    /// read to the reference server.
    fn into_delegate(self) -> DelegateReason {
        match self {
            Self::Problem(_) => DelegateReason::BoardProblems,
            Self::Unsupported(reason) => reason,
        }
    }
}

fn compilation_unsupported(key: &str) -> StoredRefusal {
    StoredRefusal::Unsupported(unsupported(format!(
        "board `{key}` requires compilation diagnostics"
    )))
}

/// The original's detail for a stored row that does not compile: the row as stored, with its
/// problem text and no skill problems.
fn refused_detail(stored: &StoredBoard, message: String) -> Value {
    json!({
        "board": {
            "key": stored.key,
            "name": stored.definition["name"],
            "description": stored.definition["description"],
            "phases": stored_phases(&stored.definition["phases"]),
            "revision": stored.revision,
            "source": "stored",
            "editable": true,
            "codeBehaviour": null,
            "problems": [message],
        },
        "canEdit": true,
    })
}

/// Phases in the original's key order; the stored jsonb value sorts keys by length.
fn stored_phases(phases: &Value) -> Value {
    const ORDER: [&str; 11] = [
        "key",
        "name",
        "description",
        "kind",
        "runner",
        "nextPhases",
        "autoStart",
        "autoStartWhen",
        "exitTool",
        "tools",
        "outcomes",
    ];
    let Some(phases) = phases.as_array() else {
        return phases.clone();
    };
    Value::Array(
        phases
            .iter()
            .map(|phase| match phase.as_object() {
                Some(object) => Value::Object(
                    ORDER
                        .iter()
                        .map(|key| {
                            (
                                (*key).to_owned(),
                                object.get(*key).cloned().unwrap_or(Value::Null),
                            )
                        })
                        .collect(),
                ),
                None => phase.clone(),
            })
            .collect(),
    )
}

pub(super) async fn review_board_in_use<'c>(
    executor: impl sqlx::Executor<'c, Database = sqlx::Postgres>,
    org_id: &str,
    project_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(REVIEW_IN_USE_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(REVIEW_BOARD_KEY)
        .fetch_one(executor)
        .await
}

async fn catalog(pool: &PgPool, org: &str, project: &str) -> Result<BoardRead, BoardCatalogError> {
    if !is_uuid(project) || !project_exists(pool, org, project).await? {
        return Ok(BoardRead::ProjectNotFound);
    }
    if split_requires_original(pool, org, project).await? {
        return Ok(delegate(DelegateReason::SplitMigrationPending));
    }
    let snapshot = registry_snapshot(pool, org, project).await?;
    if !snapshot.prepared {
        return Ok(delegate(DelegateReason::RegistryNotReady));
    }
    let work = match snapshot
        .work
        .as_ref()
        .map(BoardDefinition::from_stored)
        .transpose()
    {
        Ok(work) => work,
        Err(refusal) => return Ok(delegate(refusal.into_delegate())),
    };
    let mut refused = Vec::new();
    let mut stored = Vec::new();
    for board in &snapshot.stored {
        match BoardDefinition::from_stored(board) {
            Ok(board) => stored.push(board),
            Err(StoredRefusal::Problem(message)) => refused.push(message),
            Err(refusal) => return Ok(delegate(refusal.into_delegate())),
        }
    }
    let phases = work.iter().chain(&stored).flat_map(|board| &board.phases);
    let skills = BoardSkills::load(pool, org, project, phases).await?;
    let exists = |name: &str| skills.local_skill_exists(name);
    let skill_env = skills.env(&exists);
    let mut body = Map::new();
    let mut problems = Vec::new();
    let retired = snapshot
        .retired_review_in_use
        .then(BoardDefinition::retired_review);
    let boards = work
        .iter()
        .map(|board| (board, CatalogSource::Work))
        .chain(
            retired
                .iter()
                .map(|board| (board, CatalogSource::RetiredReview)),
        )
        .chain(stored.iter().map(|board| (board, CatalogSource::Stored)))
        .map(|(board, source)| catalog_entry(board, source, &skill_env, &mut problems))
        .collect::<Result<Vec<_>, _>>();
    let boards = match boards {
        Ok(boards) => boards,
        Err(reason) => return Ok(delegate(reason)),
    };
    body.insert("boards".to_owned(), Value::Array(boards));
    problems.extend(refused);
    if !problems.is_empty() {
        body.insert("problems".to_owned(), json!(problems));
    }
    Ok(BoardRead::Native(Value::Object(body)))
}

impl BoardDefinition {
    fn from_stored(board: &StoredBoard) -> Result<Self, StoredRefusal> {
        if board.key != WORK_BOARD_KEY && board.key != REVIEW_BOARD_KEY {
            match first_error(&board.definition) {
                Problem::Valid => {}
                Problem::Message(message) => {
                    return Err(StoredRefusal::Problem(format!(
                        "Board '{}' could not be loaded: {message}",
                        board.key
                    )));
                }
                Problem::Unported => return Err(compilation_unsupported(&board.key)),
            }
        }
        if compile(&board.definition).is_none() {
            return Err(compilation_unsupported(&board.key));
        }
        Self::deserialize(&board.definition).map_err(|error| {
            StoredRefusal::Unsupported(unsupported(format!("board `{}`: {error}", board.key)))
        })
    }

    fn retired_review() -> Self {
        Self {
            key: REVIEW_BOARD_KEY.to_owned(),
            name: "Review".to_owned(),
            description: None,
            phases: REVIEW_PHASES
                .into_iter()
                .map(|(key, name, kind)| {
                    let next: &[&str] = match key {
                        "intake" => &["review", "done", "canceled"],
                        "review" => &["intake", "done", "canceled"],
                        _ => &["review"],
                    };
                    let (runner, tools) = if key == REVIEW_BOARD_KEY {
                        (
                            json!({"context": "review", "skill": "factory-review"}),
                            json!([TOOL_RECORD_VERDICT, TOOL_REVIEW_SOURCE]),
                        )
                    } else {
                        (Value::Null, Value::Null)
                    };
                    PhaseProjection {
                        key: key.to_owned(),
                        name: name.to_owned(),
                        kind: kind.to_owned(),
                        description: None,
                        next_phases: Some(next.iter().copied().map(str::to_owned).collect()),
                        runner,
                        tools,
                        auto_start: false,
                        auto_start_when: Value::Null,
                        exit_tool: Value::Null,
                        outcomes: Value::Null,
                    }
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogSource {
    Work,
    RetiredReview,
    Stored,
}

fn catalog_entry(
    board: &BoardDefinition,
    source: CatalogSource,
    skills: &SkillEnv<'_>,
    project_problems: &mut Vec<String>,
) -> Result<Value, DelegateReason> {
    let initial = board
        .phases
        .first()
        .ok_or_else(|| unsupported("the board has no phases"))?;
    let ordered = ordered_phases(board);
    let declared = declared_moves(board, &ordered);
    let flow_phases = flow_phases(&ordered, &declared)?;
    let flow = board_flow(&flow_phases);
    let closed = source == CatalogSource::Work
        && [WORK_COMPLETED, WORK_CANCELED].iter().all(|key| {
            ordered
                .iter()
                .any(|phase| phase.key == *key && phase.kind == "terminal")
        });
    let flow_json = flow_json(&ordered, &flow, closed);
    let phase_entries = ordered
        .iter()
        .zip(&flow_phases)
        .map(|(phase, flow_phase)| phase_entry(phase, flow_phase, &board.phases))
        .collect::<Result<Vec<_>, _>>()?;

    let mut entry = Map::new();
    entry.insert("id".to_owned(), json!(board.key));
    entry.insert(
        "source".to_owned(),
        json!(if source == CatalogSource::Stored {
            "stored"
        } else {
            "builtin"
        }),
    );
    entry.insert(
        "editable".to_owned(),
        json!(source != CatalogSource::RetiredReview),
    );
    let mut problems = if source == CatalogSource::Work {
        work_code_problems(&board.key, &board.phases)
    } else {
        Vec::new()
    };
    project_problems.extend(problems.iter().cloned());
    problems.extend(skill_problems(&board.key, ordered, skills));
    if !problems.is_empty() {
        entry.insert("problems".to_owned(), json!(problems));
    }
    entry.insert("name".to_owned(), json!(board.name));
    entry.insert("title".to_owned(), json!(board.name));
    if let Some(description) = &board.description {
        entry.insert("description".to_owned(), json!(description));
    }
    entry.insert("initialPhase".to_owned(), json!(initial.key));
    entry.insert("flow".to_owned(), flow_json);
    entry.insert("phases".to_owned(), Value::Array(phase_entries));
    Ok(Value::Object(entry))
}

pub(super) fn work_starter_counts(
    stored: &StoredBoard,
    cards: &[Value],
    failed_cards: &HashSet<String>,
    now_ms: i64,
) -> Option<Value> {
    let board = BoardDefinition::from_stored(stored).ok()?;
    let initial = &board.phases.first()?.key;
    let ordered = ordered_phases(&board);
    let declared = declared_moves(&board, &ordered);
    let flow_phases = flow_phases(&ordered, &declared).ok()?;
    let flow = board_flow(&flow_phases);
    let phases = ordered
        .iter()
        .zip(&flow_phases)
        .map(|(phase, flow)| Phase {
            key: flow.key,
            kind: &phase.kind,
            role: flow.working.then_some(flow.context),
            next: flow.next,
        })
        .collect::<Vec<_>>();
    factory_starter_counts::count(
        Board {
            key: &board.key,
            initial,
            phases: &phases,
            triage: flow.triage.map(|index| phases[index].key),
            build: flow.build.map(|index| phases[index].key),
        },
        cards,
        failed_cards,
        now_ms,
    )
}

fn ordered_phases(board: &BoardDefinition) -> Vec<&PhaseProjection> {
    let mut ordered: Vec<_> = board.phases.iter().collect();
    ordered.sort_by_key(|phase| phase_order_key(&phase.key));
    ordered
}

fn declared_moves<'a>(
    board: &'a BoardDefinition,
    ordered: &[&'a PhaseProjection],
) -> Vec<Vec<&'a str>> {
    ordered
        .iter()
        .map(|phase| {
            let mut phases = stored_next_phases(phase, &board.phases);
            let mut seen = BTreeSet::new();
            phases.retain(|phase| seen.insert(*phase));
            phases
        })
        .collect()
}

fn flow_phases<'a>(
    ordered: &[&'a PhaseProjection],
    declared: &'a [Vec<&'a str>],
) -> Result<Vec<FlowPhase<'a>>, DelegateReason> {
    ordered
        .iter()
        .zip(declared)
        .map(|(phase, next)| FlowPhase::new(phase, next.as_slice()))
        .collect()
}

/// A phase as the vendor's `boardFlow` reads it. `next` is the declared move list, already
/// checked to name only phases of the board.
struct FlowPhase<'a> {
    key: &'a str,
    working: bool,
    context: &'a str,
    tools: Vec<&'a str>,
    next: &'a [&'a str],
}

impl<'a> FlowPhase<'a> {
    fn new(phase: &'a PhaseProjection, next: &'a [&'a str]) -> Result<Self, DelegateReason> {
        let working = phase.kind == "working";
        let context = if working {
            phase
                .runner
                .get("context")
                .and_then(Value::as_str)
                .unwrap_or("work")
        } else {
            ""
        };
        let mut tools = match &phase.tools {
            Value::Null => Vec::new(),
            Value::Array(items) => items
                .iter()
                .map(|tool| {
                    tool.as_str().ok_or_else(|| {
                        unsupported(format!("phase `{}` has a non-string tool", phase.key))
                    })
                })
                .collect::<Result<_, _>>()?,
            _ => {
                return Err(unsupported(format!(
                    "phase `{}` tools are not a list",
                    phase.key
                )));
            }
        };
        let mut seen = BTreeSet::new();
        tools.retain(|tool| seen.insert(*tool));
        Ok(Self {
            key: phase.key.as_str(),
            working,
            context,
            tools,
            next,
        })
    }

    /// The vendor's `grants`: a working review phase that holds `tool`.
    fn grants(&self, tool: &str) -> bool {
        self.working && self.context == REVIEW_CONTEXT && self.tools.contains(&tool)
    }

    /// A phase reaches itself or a declared move; dynamic policy remains with the original.
    fn allows(&self, to: &str) -> bool {
        self.key == to || self.next.contains(&to)
    }
}

/// Indices into the phase list for each flow role, as the vendor's `boardFlow` finds them.
#[derive(Default)]
struct Flow {
    triage: Option<usize>,
    build: Option<usize>,
    self_review: Option<usize>,
    pull_request_review: Option<usize>,
}

fn board_flow(phases: &[FlowPhase<'_>]) -> Flow {
    let count = phases.len();
    let pull_request_review = (0..count).find(|&i| phases[i].grants(TOOL_REVIEW_SOURCE));
    let self_review = (0..count).find(|&i| {
        Some(i) != pull_request_review
            && phases[i].grants(TOOL_RECORD_VERDICT)
            && !phases[i].grants(TOOL_REVIEW_SOURCE)
    });
    let handoff = self_review.or(pull_request_review);
    let build = handoff.and_then(|handoff| {
        (0..count).rev().find(|&i| {
            phases[i].working
                && Some(i) != pull_request_review
                && Some(i) != self_review
                && phases[i].allows(phases[handoff].key)
        })
    });
    let triage = build.and_then(|build| {
        (0..count).find(|&i| {
            phases[i].working
                && i != build
                && phases[i].context != REVIEW_CONTEXT
                && phases[i].context != phases[build].context
        })
    });
    Flow {
        triage,
        build,
        self_review,
        pull_request_review,
    }
}

/// Factory's board flow, including the first two terminal phases when there is no source-close mapping.
fn flow_json(phases: &[&PhaseProjection], flow: &Flow, closed: bool) -> Value {
    let mut out = Map::new();
    for (name, index) in [
        ("triage", flow.triage),
        ("build", flow.build),
        ("selfReview", flow.self_review),
        ("pullRequestReview", flow.pull_request_review),
    ] {
        if let Some(index) = index {
            out.insert(name.to_owned(), json!(phases[index].key));
        }
    }
    let mut terminals = phases.iter().filter(|phase| phase.kind == "terminal");
    let completed = if closed {
        Some(WORK_COMPLETED)
    } else {
        terminals.next().map(|phase| phase.key.as_str())
    };
    let canceled = if closed {
        Some(WORK_CANCELED)
    } else {
        terminals
            .next()
            .map(|phase| phase.key.as_str())
            .or(completed)
    };
    if let Some(key) = completed {
        out.insert("completed".to_owned(), json!(key));
    }
    if let Some(key) = canceled {
        out.insert("canceled".to_owned(), json!(key));
    }
    Value::Object(out)
}

fn phase_entry(
    phase: &PhaseProjection,
    flow: &FlowPhase<'_>,
    phases: &[PhaseProjection],
) -> Result<Value, DelegateReason> {
    let mut entry = Map::new();
    entry.insert("id".to_owned(), json!(phase.key));
    entry.insert("name".to_owned(), json!(phase.name));
    entry.insert("title".to_owned(), json!(phase.name));
    if let Some(description) = &phase.description {
        entry.insert("description".to_owned(), json!(description));
    }
    entry.insert("kind".to_owned(), json!(phase.kind));
    entry.insert("nextPhases".to_owned(), json!(flow.next));
    if flow.working {
        working_fields(phase, flow, phases, &mut entry)?;
    }
    entry.insert("transitions".to_owned(), transitions(flow.next));
    Ok(Value::Object(entry))
}

/// The fields the vendor adds only to working phases. Each is emitted when its stored value is
/// truthy in the vendor's sense (`phase.skill ? ...`), so an empty array still counts for
/// `outcomes` and `tools`.
fn working_fields(
    phase: &PhaseProjection,
    flow: &FlowPhase<'_>,
    phases: &[PhaseProjection],
    entry: &mut Map<String, Value>,
) -> Result<(), DelegateReason> {
    entry.insert("role".to_owned(), json!(flow.context));
    entry.insert("context".to_owned(), json!(flow.context));
    let runner = &phase.runner;
    let agent_id = match runner.get("agentId") {
        None | Some(Value::Null) => json!(CODE_AGENT_ID),
        Some(agent @ Value::String(_)) => agent.clone(),
        Some(_) => {
            return Err(unsupported(format!(
                "phase `{}` agentId is not a string",
                phase.key
            )));
        }
    };
    entry.insert("agentId".to_owned(), agent_id);
    match runner.get("skill") {
        None | Some(Value::Null) => {}
        Some(Value::String(skill)) if skill.is_empty() => {}
        Some(skill @ Value::String(_)) => {
            entry.insert("skill".to_owned(), skill.clone());
        }
        Some(_) => {
            return Err(unsupported(format!(
                "phase `{}` skill is not a string",
                phase.key
            )));
        }
    }
    match runner.get("goal") {
        None | Some(Value::Null) => {}
        Some(Value::Object(goal)) => {
            // The compiler rebuilds this object in declaration order, unlike PostgreSQL jsonb.
            let Some(objective) = goal.get("objective").and_then(Value::as_str) else {
                return Err(unsupported(format!(
                    "phase `{}` goal has no objective",
                    phase.key
                )));
            };
            let mut compiled = Map::new();
            compiled.insert("objective".to_owned(), json!(objective));
            if let Some(max_runs) = goal.get("maxRuns") {
                compiled.insert("maxRuns".to_owned(), max_runs.clone());
            }
            entry.insert("goal".to_owned(), Value::Object(compiled));
        }
        Some(_) => {
            return Err(unsupported(format!(
                "phase `{}` goal is not an object",
                phase.key
            )));
        }
    }
    entry.insert("autoStart".to_owned(), json!(phase.auto_start));
    if !phase.auto_start_when.is_null() {
        entry.insert(
            "autoStartWhen".to_owned(),
            compiled_rule_json(&phase.auto_start_when),
        );
    }
    match &phase.exit_tool {
        Value::Null => {}
        Value::Object(tool) => {
            let mut exit = Map::new();
            if let Some(id) = tool.get("id") {
                exit.insert("id".to_owned(), id.clone());
            }
            exit.insert(
                "autoApprove".to_owned(),
                json!(
                    tool.get("autoApprove")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                ),
            );
            if let Some(when) = tool.get("autoApproveWhen").filter(|value| !value.is_null()) {
                exit.insert("autoApproveWhen".to_owned(), compiled_rule_json(when));
            }
            entry.insert("exitTool".to_owned(), Value::Object(exit));
        }
        _ => {
            return Err(unsupported(format!(
                "phase `{}` exit tool is not an object",
                phase.key
            )));
        }
    }
    if !flow.tools.is_empty() {
        entry.insert("tools".to_owned(), json!(flow.tools));
    }
    let outcomes = match &phase.outcomes {
        Value::Array(items) if !items.is_empty() => items
            .iter()
            .map(stored_outcome)
            .collect::<Result<Vec<_>, _>>()?,
        Value::Null | Value::Array(_) => flow
            .next
            .iter()
            .filter(|to| **to != flow.key)
            .map(|to| {
                let label = phases
                    .iter()
                    .find(|other| other.key == *to)
                    .map_or(*to, |other| other.name.as_str());
                json!({ "key": to, "label": label, "to": to })
            })
            .collect(),
        _ => {
            return Err(unsupported(format!(
                "phase `{}` outcomes are not a list",
                phase.key
            )));
        }
    };
    entry.insert("outcomes".to_owned(), Value::Array(outcomes));
    Ok(())
}

/// The catalog emits compiled rules in schema order; detail keeps the stored JSON order.
fn compiled_rule_json(rule: &Value) -> Value {
    if let Some(children) = rule.get("conditions").and_then(Value::as_array) {
        let conditions = children.iter().map(compiled_rule_json).collect();
        return json!({"operator": rule["operator"], "conditions": Value::Array(conditions)});
    }
    let mut leaf = Map::new();
    for field in ["field", "operator", "value"] {
        if let Some(value) = rule.get(field) {
            leaf.insert(field.to_owned(), value.clone());
        }
    }
    Value::Object(leaf)
}

/// A stored outcome, projected to the three fields the vendor returns.
fn stored_outcome(item: &Value) -> Result<Value, DelegateReason> {
    let (Some(key), Some(label), Some(to)) = (
        item.get("key").and_then(Value::as_str),
        item.get("label").and_then(Value::as_str),
        item.get("to").and_then(Value::as_str),
    ) else {
        return Err(unsupported("a stored outcome is missing key, label or to"));
    };
    Ok(json!({ "key": key, "label": label, "to": to }))
}

/// Moves are already deduplicated when the declared phase list is built.
fn transitions(next: &[&str]) -> Value {
    Value::Array(
        next.iter()
            .map(|to| json!({ "outcome": null, "to": to }))
            .collect(),
    )
}
