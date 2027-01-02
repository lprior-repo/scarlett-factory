use crate::contracts::factory_phase_outcomes::{PendingPhaseOutcome, pending_phase_outcome};
use serde::Serialize;
use serde_json::Value;

use crate::board_engine::board::{Board, Boards};
use crate::board_engine::factory_contract::work_item_branch_source;
use crate::board_engine::relocate::DEFAULT_BOARD;
use crate::board_engine::store::DependencyError;

const LINKED_LIMIT: usize = 100;

const MAX_ATTEMPTS: u32 = 3;

pub struct Binding<'a> {
    pub id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub role: &'a str,
}

pub struct ClearPhaseOutcome<'a> {
    pub org_id: &'a str,
    pub id: &'a str,
    pub user_id: &'a str,
    pub expected_revision: u64,
}

pub trait OutcomeStore {
    fn get_card(&self, org_id: &str, id: &str) -> Result<Option<Value>, DependencyError>;
    fn list_linked(&self, card: &Value, limit: usize) -> Result<Vec<Value>, DependencyError>;
    fn clear_phase_outcome(&self, args: &ClearPhaseOutcome<'_>) -> Result<(), DependencyError>;
}

pub trait BoardSource {
    fn load(&self, binding: &Binding<'_>) -> Result<Boards, DependencyError>;
}

pub trait PullRequestDiscovery {
    fn discover(&self, org_id: &str, factory_project_id: &str) -> Result<(), DependencyError>;
}

pub trait ReviewLinks {
    fn has_pull_request(&self, card: &Value) -> bool;
    fn reviewed_on_linked_card(&self, boards: &Boards, card: &Value, linked: &[Value]) -> bool;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub board: &'a str,
    pub stage: &'a str,
    pub expected_revision: u64,
    pub actor: Actor<'a>,
    pub ingress: Ingress,
    pub cause: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub binding_id: &'a str,
    pub role: &'a str,
}

#[derive(Serialize)]
pub struct Ingress {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveResult {
    Accepted,
    Rejected { code: String, reason: String },
}

pub trait BoardEngine {
    fn request_move(&self, request: &MoveRequest<'_>) -> Result<MoveResult, DependencyError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeError {
    Dependency(DependencyError),
    Rejected {
        code: String,
        message: String,
        settled: bool,
    },
    Malformed(&'static str),
    Exhausted {
        attempts: u32,
    },
}

impl From<DependencyError> for OutcomeError {
    fn from(error: DependencyError) -> Self {
        Self::Dependency(error)
    }
}

pub struct OutcomeDeps<'a> {
    pub store: &'a dyn OutcomeStore,
    pub boards: &'a dyn BoardSource,
    pub engine: &'a dyn BoardEngine,
    pub links: &'a dyn ReviewLinks,
    pub discover: Option<&'a dyn PullRequestDiscovery>,
}

pub fn apply_phase_outcome(
    deps: &OutcomeDeps<'_>,
    binding: &Binding<'_>,
) -> Result<bool, OutcomeError> {
    for attempt in 1..=MAX_ATTEMPTS {
        let Some(card) = deps.store.get_card(binding.org_id, binding.work_item_id)? else {
            return Ok(false);
        };
        let board_id = match card.get("board").and_then(Value::as_str) {
            Some(board) => board,
            None => DEFAULT_BOARD,
        };
        let boards = deps.boards.load(binding)?;
        let Some(pending) = boards
            .get(board_id)
            .and_then(|board| pending_phase_outcome(board.phases(), &card))
        else {
            return Ok(false);
        };
        let held = held_stage(&card)?;
        match review_step(deps, binding, &card, &boards, board_id, pending.to, attempt)? {
            ReviewStep::Settled => return Ok(true),
            ReviewStep::Retry => continue,
            ReviewStep::Pass => {}
        }
        let request = move_request(binding, board_id, held, &pending, revision_of(&card)?);
        match deps.engine.request_move(&request)? {
            MoveResult::Accepted => return Ok(true),
            MoveResult::Rejected { code, reason } => {
                if code == "stale" && attempt < MAX_ATTEMPTS {
                    continue;
                }
                return Err(refusal(&pending, code, &reason));
            }
        }
    }
    Err(OutcomeError::Exhausted {
        attempts: MAX_ATTEMPTS,
    })
}

enum ReviewStep {
    Settled,
    Retry,
    Pass,
}

fn review_step(
    deps: &OutcomeDeps<'_>,
    binding: &Binding<'_>,
    card: &Value,
    boards: &Boards,
    board_id: &str,
    to: &str,
    attempt: u32,
) -> Result<ReviewStep, OutcomeError> {
    if deps.links.has_pull_request(card) || !is_review_phase(boards, board_id, to) {
        return Ok(ReviewStep::Pass);
    }
    let mut linked = deps.store.list_linked(card, LINKED_LIMIT)?;
    if !deps.links.reviewed_on_linked_card(boards, card, &linked)
        && let Some(discover) = deps.discover
    {
        discover.discover(binding.org_id, binding.factory_project_id)?;
        linked = deps.store.list_linked(card, LINKED_LIMIT)?;
    }
    if !deps.links.reviewed_on_linked_card(boards, card, &linked) {
        return Ok(ReviewStep::Pass);
    }
    let cleared = deps.store.clear_phase_outcome(&ClearPhaseOutcome {
        org_id: binding.org_id,
        id: binding.work_item_id,
        user_id: &format!("agent:{}", binding.id),
        expected_revision: revision_of(card)?,
    });
    match cleared {
        Ok(()) => Ok(ReviewStep::Settled),
        Err(DependencyError::Conflict) if attempt < MAX_ATTEMPTS => Ok(ReviewStep::Retry),
        Err(error) => Err(error.into()),
    }
}

fn held_stage(card: &Value) -> Result<&str, OutcomeError> {
    card.get("stages")
        .and_then(Value::as_array)
        .and_then(|stages| stages.first())
        .and_then(Value::as_str)
        .ok_or(OutcomeError::Malformed("card holds no stage"))
}

fn move_request<'a>(
    binding: &Binding<'a>,
    board: &'a str,
    held: &str,
    pending: &PendingPhaseOutcome<'a>,
    expected_revision: u64,
) -> MoveRequest<'a> {
    MoveRequest {
        org_id: binding.org_id,
        factory_project_id: binding.factory_project_id,
        work_item_id: binding.work_item_id,
        board,
        stage: pending.to,
        expected_revision,
        actor: Actor {
            kind: "agent",
            binding_id: binding.id,
            role: binding.role,
        },
        ingress: Ingress {
            kind: "agent",
            identity: format!("{}:outcome:{}:{}", binding.id, held, pending.at),
        },
        cause: format!("{}: {}", pending.label, pending.reason),
    }
}

fn refusal(pending: &PendingPhaseOutcome<'_>, code: String, reason: &str) -> OutcomeError {
    let stale = code == "stale";
    OutcomeError::Rejected {
        message: format!(
            "{code}: The board engine refused outcome {} ({}): {reason}",
            pending.outcome, pending.label
        ),
        code,
        settled: !stale,
    }
}

fn revision_of(card: &Value) -> Result<u64, OutcomeError> {
    card.get("revision")
        .and_then(Value::as_u64)
        .ok_or(OutcomeError::Malformed("card has no revision"))
}

fn is_review_phase(boards: &Boards, board_id: &str, stage: &str) -> bool {
    boards
        .get(board_id)
        .and_then(|board| board.role_for_phase(stage))
        == Some("review")
}

pub fn reviewed_on_linked_card(boards: &Boards, card: &Value, linked: &[Value]) -> bool {
    linked.iter().any(|linked| {
        linked.get("parentWorkItemId") == card.get("id")
            && is_pull_request_source(&work_item_branch_source(linked.get("externalSource")))
            && !is_canceled_card(boards, linked)
    })
}

fn is_pull_request_source(source: &str) -> bool {
    matches!(source, "github-pr" | "gitlab-pr")
}

fn is_canceled_card(boards: &Boards, card: &Value) -> bool {
    let Some([stage]) = card
        .get("stages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return false;
    };
    let Some(stage) = stage.as_str() else {
        return false;
    };
    let Some(board) = boards.get(board_id_of(card)) else {
        return false;
    };
    match board.phase_kind(stage) {
        None | Some("working") | Some("resting") => false,
        _ => match board
            .source_closed_completed()
            .or_else(|| first_terminal_phase(board))
        {
            Some(completed) => stage != completed,
            None => true,
        },
    }
}

fn board_id_of(card: &Value) -> &str {
    match card.get("board").and_then(Value::as_str) {
        Some(board) => board,
        None => DEFAULT_BOARD,
    }
}

fn first_terminal_phase(board: &Board) -> Option<&str> {
    board
        .phases()
        .iter()
        .find(|(_, phase)| phase.get("kind").and_then(Value::as_str) == Some("terminal"))
        .map(|(phase, _)| phase.as_str())
}
