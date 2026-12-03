//! Native `GET /web/factory/projects/:id/boards` for a project whose only stored board is the
//! seeded Work board. The body lists Work with its phases, flow and transitions, as the vendor's
//! `board-catalog.js` route builds them. Every condition this slice cannot prove is delegated to
//! Node before any write: a legacy split still pending, an unseeded Work row (the vendor writes it
//! on this read), a `review` board in use, any other stored board, board problems (the vendor
//! reports them at the top level of the body, which this slice does not model), or a stored row
//! it cannot project the way the vendor does.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_boards::{
    BoardGet, BoardProjection, BoardReadError, BoardSource, PhaseProjection, SkillEnv,
    WORK_BOARD_KEY, read_board, stored_next_phases,
};
use super::factory_metrics_storage::{
    MetricsStorageError, require_seeded_work, split_migration_pending,
};
use super::factory_projects::is_uuid;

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

/// Why this slice hands the request to Node. Every variant is decided before any effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateReason {
    /// A legacy `work_items` row the vendor's `ensureReady` copies first.
    SplitMigrationPending,
    /// The project has no Work row; the vendor's `describe()` writes it on this read.
    WorkNotSeeded,
    /// A card still sits on the legacy `review` board.
    ReviewBoardInUse,
    /// The vendor may seed or migrate this definition, or load additional stored boards.
    WorkNotReady,
    /// Work carries problems; the vendor reports them at the top level, which is not modelled.
    BoardProblems,
    /// A stored row this slice cannot project the way the vendor does.
    UnsupportedRow(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum BoardRead {
    Native(Value),
    /// 404 `Project not found`: the id is not a UUID, or no such project in the org.
    ProjectNotFound,
    Delegate(DelegateReason),
}

#[derive(Debug, thiserror::Error)]
pub enum BoardCatalogError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("board readiness: {0}")]
    Readiness(MetricsStorageError),
    #[error(transparent)]
    Board(#[from] BoardReadError),
}

/// Reads a seeded Work catalog or its persisted definition. Other board keys use the original.
pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    definition: bool,
) -> Result<BoardRead, BoardCatalogError> {
    if is_uuid(project_id) && project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        // Project lookup is UUID-typed; board storage uses the raw text scope.
        return Ok(delegate(unsupported("noncanonical project scope")));
    }
    let skills = BTreeSet::new();
    let env = SkillEnv {
        project_skills: &skills,
        local_skill_exists: &|_| false,
    };
    let board = match read_board(pool, org_id, project_id, WORK_BOARD_KEY, &env).await? {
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
    match require_seeded_work(pool, org_id, project_id).await {
        Ok(()) => {}
        Err(MetricsStorageError::UnsupportedBoard) => {
            return Ok(delegate(DelegateReason::WorkNotReady));
        }
        Err(error) => return Err(BoardCatalogError::Readiness(error)),
    }
    if review_board_in_use(pool, org_id, project_id).await? {
        return Ok(delegate(DelegateReason::ReviewBoardInUse));
    }
    if !board.problems.is_empty() {
        return Ok(delegate(DelegateReason::BoardProblems));
    }
    if definition {
        return Ok(BoardRead::Native(
            json!({"board": board.to_json(), "canEdit": true}),
        ));
    }
    Ok(match work_entry(&board) {
        Ok(entry) => BoardRead::Native(json!({ "boards": [entry] })),
        Err(reason) => delegate(reason),
    })
}

fn delegate(reason: DelegateReason) -> BoardRead {
    BoardRead::Delegate(reason)
}

fn unsupported(reason: impl Into<String>) -> DelegateReason {
    DelegateReason::UnsupportedRow(reason.into())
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

/// The vendor's `board` entry for Work (`routes/board-catalog.js`).
fn work_entry(board: &BoardProjection) -> Result<Value, DelegateReason> {
    let initial = board
        .phases
        .first()
        .ok_or_else(|| unsupported("the Work row has no phases"))?;
    // Code locks required moves but the compiled board uses the stored declaration in its order.
    let declared: Vec<Vec<&str>> = board
        .phases
        .iter()
        .map(|phase| {
            let mut phases = stored_next_phases(phase, &board.phases);
            let mut seen = BTreeSet::new();
            phases.retain(|phase| seen.insert(*phase));
            phases
        })
        .collect();
    if let Some(to) = declared
        .iter()
        .flatten()
        .find(|to| !board.phases.iter().any(|phase| phase.key == **to))
    {
        return Err(unsupported(format!(
            "nextPhases names unknown phase `{to}`"
        )));
    }
    let flow_phases = board
        .phases
        .iter()
        .zip(&declared)
        .map(|(phase, next)| FlowPhase::new(phase, next.as_slice()))
        .collect::<Result<Vec<_>, _>>()?;
    let flow = board_flow(&flow_phases);
    let flow_json = flow_json(&flow_phases, &flow)?;
    let phase_entries = board
        .phases
        .iter()
        .zip(&flow_phases)
        .map(|(phase, flow_phase)| phase_entry(phase, flow_phase, &board.phases))
        .collect::<Result<Vec<_>, _>>()?;

    let mut entry = Map::new();
    entry.insert("id".to_owned(), json!(board.key));
    entry.insert(
        "source".to_owned(),
        json!(match board.source {
            BoardSource::Builtin => "builtin",
            BoardSource::Stored => "stored",
        }),
    );
    entry.insert("editable".to_owned(), json!(true));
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
                .ok_or_else(|| {
                    unsupported(format!(
                        "working phase `{}` has no runner context",
                        phase.key
                    ))
                })?
        } else {
            ""
        };
        let tools = match &phase.tools {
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

/// The vendor's `catalogFlow`: role keys in its order, then Work's completed and canceled phases.
fn flow_json(phases: &[FlowPhase<'_>], flow: &Flow) -> Result<Value, DelegateReason> {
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
    for (name, key) in [("completed", WORK_COMPLETED), ("canceled", WORK_CANCELED)] {
        if !phases.iter().any(|phase| phase.key == key) {
            return Err(unsupported(format!("the Work row has no `{key}` phase")));
        }
        out.insert(name.to_owned(), json!(key));
    }
    Ok(Value::Object(out))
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
        entry.insert("autoStartWhen".to_owned(), phase.auto_start_when.clone());
    }
    match &phase.exit_tool {
        Value::Null => {}
        Value::Object(tool) => {
            let mut exit = Map::new();
            for field in ["id", "autoApprove"] {
                if let Some(value) = tool.get(field) {
                    exit.insert(field.to_owned(), value.clone());
                }
            }
            if let Some(when) = tool.get("autoApproveWhen").filter(|value| !value.is_null()) {
                exit.insert("autoApproveWhen".to_owned(), when.clone());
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
    match &phase.tools {
        Value::Null => {}
        Value::Array(_) => {
            entry.insert("tools".to_owned(), phase.tools.clone());
        }
        _ => {
            return Err(unsupported(format!(
                "phase `{}` tools are not a list",
                phase.key
            )));
        }
    }
    let outcomes = match &phase.outcomes {
        Value::Array(items) => items
            .iter()
            .map(stored_outcome)
            .collect::<Result<Vec<_>, _>>()?,
        Value::Null => flow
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
