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
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::factory_skill_originals::resolve_local_root;
use super::factory_starter_counts::{self, Board, Phase};

const WORK_COMPLETED: &str = "done";
const WORK_CANCELED: &str = "canceled";
const REVIEW_BOARD_KEY: &str = "review";
const REVIEW_CONTEXT: &str = "review";
const CODE_AGENT_ID: &str = "code-agent";
const TOOL_REVIEW_SOURCE: &str = "factory_review_source";
const TOOL_RECORD_VERDICT: &str = "factory_record_review_verdict";

const REVIEW_IN_USE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_board_items b \
     WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = $3 \
     AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(to_jsonb(b.stages)) AS s(stage) \
     WHERE s.stage NOT IN ('done', 'canceled')))";

#[derive(Debug, Clone, PartialEq)]
pub(super) enum BoardRead {
    Native(Value),
    ProjectNotFound,
    BoardNotFound(Value),
}

#[derive(Debug, thiserror::Error)]
pub enum BoardCatalogError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Board(#[from] BoardReadError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error("{0}")]
    Unsupported(String),
}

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
        if !registry_snapshot(pool, org_id, project_id).await?.prepared {
            return Err(BoardCatalogError::Unsupported(
                "board registry not ready".to_owned(),
            ));
        }
        get = read_board(pool, org_id, project_id, WORK_BOARD_KEY, &env).await?;
    }
    let board = match get {
        BoardGet::Found(board) => board,
        BoardGet::InvalidProjectId | BoardGet::ProjectNotFound => {
            return Ok(BoardRead::ProjectNotFound);
        }
        BoardGet::WorkNotSeeded => {
            return Err(BoardCatalogError::Unsupported(
                "work board not seeded".to_owned(),
            ));
        }
        BoardGet::InvalidBoardKey | BoardGet::BoardNotFound => {
            return Err(BoardCatalogError::Unsupported(
                "the Work board key was refused".to_owned(),
            ));
        }
    };
    if !work_definition_ready(pool, org_id, project_id).await? {
        return Err(BoardCatalogError::Unsupported(
            "work board definition not ready".to_owned(),
        ));
    }
    let mut body = detail_response(&board, true);
    if let Err(StoredRefusal::Problem(message)) = validate_stored(WORK_BOARD_KEY, &body["board"]) {
        body["board"]["problems"] = json!([message]);
    }
    Ok(BoardRead::Native(body))
}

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
    let snapshot = registry_snapshot(pool, org_id, project_id).await?;
    if !snapshot.prepared && board_key == REVIEW_BOARD_KEY {
        return Err(BoardCatalogError::Unsupported(
            "board registry not ready".to_owned(),
        ));
    }
    let Some(stored) = snapshot
        .stored
        .into_iter()
        .find(|board| board.key == board_key)
    else {
        if board_key == REVIEW_BOARD_KEY
            && let Some(hidden) = hidden_review_board(pool, org_id, project_id).await?
        {
            let review_in_use = review_board_in_use(pool, org_id, project_id).await?;
            return hidden_review_detail(hidden, review_in_use);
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
        Err(StoredRefusal::Unsupported(reason)) => {
            return Err(BoardCatalogError::Unsupported(reason));
        }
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

fn hidden_review_detail(
    stored: StoredBoard,
    review_in_use: bool,
) -> Result<BoardRead, BoardCatalogError> {
    let revision = stored.revision;
    let board = match BoardDefinition::from_stored(&stored) {
        Ok(board) => board,
        Err(StoredRefusal::Problem(message)) => {
            return Ok(BoardRead::Native(refused_detail(&stored, message)));
        }
        Err(StoredRefusal::Unsupported(reason)) => {
            return Err(BoardCatalogError::Unsupported(reason));
        }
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

pub(super) fn split_requires_original() -> bool {
    std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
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

enum StoredRefusal {
    Problem(String),
    Unsupported(String),
}

fn compilation_unsupported(key: &str) -> StoredRefusal {
    StoredRefusal::Unsupported(format!("board `{key}` requires compilation diagnostics"))
}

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
    let snapshot = registry_snapshot(pool, org, project).await?;
    if !snapshot.prepared {
        return Err(BoardCatalogError::Unsupported(
            "board registry not ready".to_owned(),
        ));
    }
    let mut problems = Vec::new();
    let own_review = snapshot
        .stored
        .iter()
        .any(|board| board.key == REVIEW_BOARD_KEY);
    let review_in_use = if own_review {
        false
    } else {
        review_board_in_use(pool, org, project).await?
    };
    let work = match snapshot
        .work
        .as_ref()
        .map(BoardDefinition::from_stored)
        .transpose()
    {
        Ok(work) => work,
        Err(StoredRefusal::Problem(message)) => {
            problems.push(message);
            None
        }
        Err(StoredRefusal::Unsupported(reason)) => {
            return Err(BoardCatalogError::Unsupported(reason));
        }
    };
    let mut refused = Vec::new();
    let mut stored = Vec::new();
    for board in &snapshot.stored {
        match BoardDefinition::from_stored(board) {
            Ok(board) => stored.push(board),
            Err(StoredRefusal::Problem(message)) => refused.push(message),
            Err(StoredRefusal::Unsupported(reason)) => {
                return Err(BoardCatalogError::Unsupported(reason));
            }
        }
    }
    let phases = work.iter().chain(&stored).flat_map(|board| &board.phases);
    let skills = BoardSkills::load(pool, org, project, phases).await?;
    let exists = |name: &str| skills.local_skill_exists(name);
    let skill_env = skills.env(&exists);
    let mut body = Map::new();
    let retired = review_in_use.then(BoardDefinition::retired_review);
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
        .collect::<Vec<_>>();
    body.insert("boards".to_owned(), Value::Array(boards));
    problems.extend(refused);
    if !problems.is_empty() {
        body.insert("problems".to_owned(), json!(problems));
    }
    Ok(BoardRead::Native(Value::Object(body)))
}

fn validate_stored(key: &str, definition: &Value) -> Result<(), StoredRefusal> {
    let compiled = compile(definition).is_some();
    if key != REVIEW_BOARD_KEY && (key != WORK_BOARD_KEY || !compiled) {
        match first_error(definition) {
            Problem::Valid => {}
            Problem::Message(message) => {
                return Err(StoredRefusal::Problem(format!(
                    "Board '{key}' could not be loaded: {message}"
                )));
            }
            Problem::Unported => return Err(compilation_unsupported(key)),
        }
    }
    compiled
        .then_some(())
        .ok_or_else(|| compilation_unsupported(key))
}

impl BoardDefinition {
    fn from_stored(board: &StoredBoard) -> Result<Self, StoredRefusal> {
        validate_stored(&board.key, &board.definition)?;
        Self::deserialize(&board.definition)
            .map_err(|error| StoredRefusal::Unsupported(format!("board `{}`: {error}", board.key)))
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
) -> Value {
    let initial = board.phases.first().map_or("", |phase| phase.key.as_str());
    let ordered = ordered_phases(board);
    let declared = declared_moves(board, &ordered);
    let flow_phases = flow_phases(&ordered, &declared);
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
        .collect();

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
    entry.insert("initialPhase".to_owned(), json!(initial));
    entry.insert("flow".to_owned(), flow_json);
    entry.insert("phases".to_owned(), Value::Array(phase_entries));
    Value::Object(entry)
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
    let flow_phases = flow_phases(&ordered, &declared);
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
) -> Vec<FlowPhase<'a>> {
    ordered
        .iter()
        .zip(declared)
        .map(|(phase, next)| FlowPhase::new(phase, next.as_slice()))
        .collect()
}

struct FlowPhase<'a> {
    key: &'a str,
    working: bool,
    context: &'a str,
    tools: Vec<&'a str>,
    next: &'a [&'a str],
}

impl<'a> FlowPhase<'a> {
    fn new(phase: &'a PhaseProjection, next: &'a [&'a str]) -> Self {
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
        let mut tools: Vec<&'a str> = match &phase.tools {
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let mut seen = BTreeSet::new();
        tools.retain(|tool| seen.insert(*tool));
        Self {
            key: phase.key.as_str(),
            working,
            context,
            tools,
            next,
        }
    }

    fn grants(&self, tool: &str) -> bool {
        self.working && self.context == REVIEW_CONTEXT && self.tools.contains(&tool)
    }

    fn allows(&self, to: &str) -> bool {
        self.key == to || self.next.contains(&to)
    }
}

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

fn phase_entry(phase: &PhaseProjection, flow: &FlowPhase<'_>, phases: &[PhaseProjection]) -> Value {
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
        working_fields(phase, flow, phases, &mut entry);
    }
    entry.insert("transitions".to_owned(), transitions(flow.next));
    Value::Object(entry)
}

fn working_fields(
    phase: &PhaseProjection,
    flow: &FlowPhase<'_>,
    phases: &[PhaseProjection],
    entry: &mut Map<String, Value>,
) {
    entry.insert("role".to_owned(), json!(flow.context));
    entry.insert("context".to_owned(), json!(flow.context));
    let runner = &phase.runner;
    let agent_id = runner
        .get("agentId")
        .filter(|agent| !agent.is_null())
        .cloned()
        .unwrap_or_else(|| json!(CODE_AGENT_ID));
    entry.insert("agentId".to_owned(), agent_id);
    if let Some(skill) = runner.get("skill") {
        entry.insert("skill".to_owned(), skill.clone());
    }
    if let Some(goal) = runner.get("goal") {
        let mut compiled = Map::new();
        compiled.insert("objective".to_owned(), goal["objective"].clone());
        if let Some(max_runs) = goal.get("maxRuns") {
            compiled.insert("maxRuns".to_owned(), max_runs.clone());
        }
        entry.insert("goal".to_owned(), Value::Object(compiled));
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
        _ => {}
    }
    if !flow.tools.is_empty() {
        entry.insert("tools".to_owned(), json!(flow.tools));
    }
    let outcomes: Vec<Value> = match &phase.outcomes {
        Value::Array(items) if !items.is_empty() => items.iter().map(stored_outcome).collect(),
        _ => flow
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
    };
    entry.insert("outcomes".to_owned(), Value::Array(outcomes));
}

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

fn stored_outcome(item: &Value) -> Value {
    json!({ "key": item["key"], "label": item["label"], "to": item["to"] })
}

fn transitions(next: &[&str]) -> Value {
    Value::Array(
        next.iter()
            .map(|to| json!({ "outcome": null, "to": to }))
            .collect(),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fresh_schema::ensure_public_schema;
    use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;
    use replay_db_rs::{ReplayDb, ToolPaths};

    const R_LEGACY: &str = "a2000000-0000-4000-8000-000000000001";
    const R_CANONICAL: &str = "a2000000-0000-4000-8000-000000000002";
    const R_OWN: &str = "a2000000-0000-4000-8000-000000000003";
    const R_WORK: &str = "a2000000-0000-4000-8000-000000000004";

    const FIXTURE: &str = "
        CREATE TABLE work_items (
            id uuid PRIMARY KEY,
            org_id text NOT NULL,
            factory_project_id text NOT NULL,
            board text,
            stages jsonb NOT NULL DEFAULT '[]'::jsonb,
            stage_history jsonb NOT NULL DEFAULT '[]'::jsonb,
            sessions jsonb NOT NULL DEFAULT '{}'::jsonb,
            created_by text NOT NULL DEFAULT 'owner',
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now()
        );
        INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
            ('a2000000-0000-4000-8000-000000000001', 'local', 'owner', 'Legacy review', '2026-02-01', '2026-02-01'),
            ('a2000000-0000-4000-8000-000000000002', 'local', 'owner', 'Canonical review', '2026-02-01', '2026-02-01'),
            ('a2000000-0000-4000-8000-000000000003', 'local', 'owner', 'Own review', '2026-02-01', '2026-02-01'),
            ('a2000000-0000-4000-8000-000000000004', 'local', 'owner', 'Work project', '2026-02-01', '2026-02-01');
        INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, description, position, revision, created_by, created_at, updated_by, updated_at) VALUES
            ('91000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-000000000001', 'review', 'Review', NULL, 1, 1, 'factory', '2026-02-01', 'factory', '2026-02-01'),
            ('91000000-0000-4000-8000-000000000002', 'local', 'a2000000-0000-4000-8000-000000000002', 'review', 'Review', NULL, 1, 1, 'factory', '2026-02-01', 'factory', '2026-02-01'),
            ('91000000-0000-4000-8000-000000000003', 'local', 'a2000000-0000-4000-8000-000000000003', 'review', 'My Review', NULL, 1, 1, 'owner', '2026-02-01', 'owner', '2026-02-01'),
            ('91000000-0000-4000-8000-000000000011', 'local', 'a2000000-0000-4000-8000-000000000001', 'work', 'Work', NULL, 0, 1, 'factory', '2026-02-01', 'factory', '2026-02-01'),
            ('91000000-0000-4000-8000-000000000012', 'local', 'a2000000-0000-4000-8000-000000000002', 'work', 'Work', NULL, 0, 1, 'factory', '2026-02-01', 'factory', '2026-02-01'),
            ('91000000-0000-4000-8000-000000000013', 'local', 'a2000000-0000-4000-8000-000000000003', 'work', 'Work', NULL, 0, 1, 'factory', '2026-02-01', 'factory', '2026-02-01');
        INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, description, kind, runner, next_phases, auto_start, auto_start_when, exit_tool, tools, outcomes) VALUES
            ('92000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-000000000001', 'review', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000002', 'local', 'a2000000-0000-4000-8000-000000000001', 'review', 'review', 1, 'Reviewing', NULL, 'working', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000003', 'local', 'a2000000-0000-4000-8000-000000000001', 'review', 'done', 2, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000004', 'local', 'a2000000-0000-4000-8000-000000000001', 'review', 'canceled', 3, 'Canceled', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000005', 'local', 'a2000000-0000-4000-8000-000000000002', 'review', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000006', 'local', 'a2000000-0000-4000-8000-000000000002', 'review', 'review', 1, 'Reviewing', NULL, 'working', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000007', 'local', 'a2000000-0000-4000-8000-000000000002', 'review', 'done', 2, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000008', 'local', 'a2000000-0000-4000-8000-000000000002', 'review', 'canceled', 3, 'Canceled', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000009', 'local', 'a2000000-0000-4000-8000-000000000003', 'review', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000010', 'local', 'a2000000-0000-4000-8000-000000000003', 'review', 'review', 1, 'Reviewing', NULL, 'working', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000011', 'local', 'a2000000-0000-4000-8000-000000000003', 'review', 'done', 2, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000012', 'local', 'a2000000-0000-4000-8000-000000000003', 'review', 'canceled', 3, 'Canceled', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000013', 'local', 'a2000000-0000-4000-8000-000000000001', 'work', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000014', 'local', 'a2000000-0000-4000-8000-000000000001', 'work', 'doing', 1, 'Doing', NULL, 'working', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000015', 'local', 'a2000000-0000-4000-8000-000000000001', 'work', 'done', 2, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000016', 'local', 'a2000000-0000-4000-8000-000000000001', 'work', 'canceled', 3, 'Canceled', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000017', 'local', 'a2000000-0000-4000-8000-000000000002', 'work', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000018', 'local', 'a2000000-0000-4000-8000-000000000002', 'work', 'doing', 1, 'Doing', NULL, 'working', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000019', 'local', 'a2000000-0000-4000-8000-000000000002', 'work', 'done', 2, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000020', 'local', 'a2000000-0000-4000-8000-000000000002', 'work', 'canceled', 3, 'Canceled', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000021', 'local', 'a2000000-0000-4000-8000-000000000003', 'work', 'intake', 0, 'Intake', NULL, 'resting', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000022', 'local', 'a2000000-0000-4000-8000-000000000003', 'work', 'doing', 1, 'Doing', NULL, 'working', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000023', 'local', 'a2000000-0000-4000-8000-000000000003', 'work', 'done', 2, 'Done', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL),
            ('92000000-0000-4000-8000-000000000024', 'local', 'a2000000-0000-4000-8000-000000000003', 'work', 'canceled', 3, 'Canceled', NULL, 'terminal', NULL, NULL, false, NULL, NULL, NULL, NULL);
        INSERT INTO work_items (id, org_id, factory_project_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES
            ('93000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-000000000001', 'review', '[\"review\"]', '[]', '{}', 'owner', '2026-02-01', '2026-02-01');
        INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES
            ('94000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-000000000002', '95000000-0000-4000-8000-000000000001', 'review', '[\"review\"]', '[]', '{}', 'owner', '2026-02-01', '2026-02-01');
        INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
            ('95000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-000000000002', 'Canonical review card', '2026-02-01', '2026-02-01');
        INSERT INTO factory_board_definition_versions (id, org_id, factory_project_id, version, seeded_boards, applied_migrations, updated_at) VALUES
            ('96000000-0000-4000-8000-000000000001', 'local', 'a2000000-0000-4000-8000-000000000001', 'fixture', '[\"work\",\"review\"]', '[\"work-phase-runners-v1\",\"self-review-switch-v1\",\"auto-run-switch-v1\",\"work-phase-outcomes-v1\"]', '2026-02-01'),
            ('96000000-0000-4000-8000-000000000002', 'local', 'a2000000-0000-4000-8000-000000000002', 'fixture', '[\"work\",\"review\"]', '[\"work-phase-runners-v1\",\"self-review-switch-v1\",\"auto-run-switch-v1\",\"work-phase-outcomes-v1\"]', '2026-02-01'),
            ('96000000-0000-4000-8000-000000000003', 'local', 'a2000000-0000-4000-8000-000000000003', 'fixture', '[\"work\",\"review\"]', '[\"work-phase-runners-v1\",\"self-review-switch-v1\",\"auto-run-switch-v1\",\"work-phase-outcomes-v1\"]', '2026-02-01');
    ";

    static DB: tokio::sync::OnceCell<ReplayDb> = tokio::sync::OnceCell::const_new();

    async fn fixture() -> &'static ReplayDb {
        DB.get_or_init(|| async {
            let tools = match ToolPaths::from_path() {
                Ok(tools) => tools,
                Err(error) => unreachable!("tool paths failed: {error:?}"),
            };
            let db = match ReplayDb::start(tools).await {
                Ok(db) => db,
                Err(error) => unreachable!("replay database failed to start: {error:?}"),
            };
            let pool = storage_at(&db.url()).pool;
            let mut conn = match pool.acquire().await {
                Ok(conn) => conn,
                Err(error) => unreachable!("pool acquire failed: {error:?}"),
            };
            if let Err(error) = ensure_public_schema(&mut *conn).await {
                unreachable!("schema initialization failed: {error:?}");
            }
            if let Err(error) = db.apply(FIXTURE).await {
                unreachable!("fixture apply failed: {error:?}");
            }
            db
        })
        .await
    }

    async fn detail(project: &str, key: &str) -> Value {
        let db = fixture().await;
        let pool = storage_at(&db.url()).pool;
        match super::get(&pool, "local", project, Some(key)).await {
            Ok(BoardRead::Native(body)) => body,
            Ok(other) => unreachable!("unexpected board read: {other:?}"),
            Err(error) => unreachable!("board detail failed: {error:?}"),
        }
    }

    async fn catalog(project: &str) -> Value {
        let db = fixture().await;
        let pool = storage_at(&db.url()).pool;
        match super::get(&pool, "local", project, None).await {
            Ok(BoardRead::Native(body)) => body,
            Ok(other) => unreachable!("unexpected catalog read: {other:?}"),
            Err(error) => unreachable!("board catalog failed: {error:?}"),
        }
    }

    fn boards(catalog: &Value) -> Vec<&Value> {
        match catalog["boards"].as_array() {
            Some(boards) => boards.iter().collect(),
            None => unreachable!("catalog missing boards"),
        }
    }

    #[tokio::test]
    async fn legacy_review_placement_stays_stored_and_unretired() {
        let body = detail(R_LEGACY, "review").await;
        assert_eq!(body["board"]["source"], json!("stored"));
        assert_eq!(body["board"]["key"], json!("review"));
        assert_eq!(body["canEdit"], json!(true));

        let catalog = catalog(R_LEGACY).await;
        let boards = boards(&catalog);
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0]["id"], json!("work"));
        assert!(boards.iter().all(|board| board["id"] != json!("review")));
    }

    #[tokio::test]
    async fn canonical_review_placement_retires_review_board() {
        let body = detail(R_CANONICAL, "review").await;
        assert_eq!(body["board"]["source"], json!("builtin"));

        let catalog = catalog(R_CANONICAL).await;
        let boards = boards(&catalog);
        assert_eq!(boards.len(), 2);
        let review = boards
            .iter()
            .find(|board| board["id"] == json!("review"))
            .copied()
            .unwrap_or(&boards[0]);
        assert_eq!(review["source"], json!("builtin"));
        assert_eq!(review["editable"], json!(false));
        assert_eq!(review["name"], json!("Review"));
    }

    #[tokio::test]
    async fn own_review_board_wins_over_retirement() {
        let body = detail(R_OWN, "review").await;
        assert_eq!(body["board"]["source"], json!("stored"));
        assert_eq!(body["board"]["name"], json!("My Review"));

        let catalog = catalog(R_OWN).await;
        let boards = boards(&catalog);
        assert_eq!(boards.len(), 2);
        let review = boards
            .iter()
            .filter(|board| board["id"] == json!("review"))
            .copied()
            .collect::<Vec<_>>();
        assert_eq!(review.len(), 1);
        assert_eq!(review[0]["source"], json!("stored"));
        assert_eq!(review[0]["editable"], json!(true));
    }

    #[tokio::test]
    async fn work_board_detail_stays_builtin() {
        let body = detail(R_WORK, "work").await;
        assert_eq!(body["board"]["source"], json!("builtin"));
        assert_eq!(body["canEdit"], json!(true));
    }
}
