//! Moving a card by the outcome its session reported (`rules/phase-outcome-move.js`
//! `applyPhaseOutcome`): the pending outcome of the card's phase, the review shortcut when a
//! linked pull request card already reviewed it, and the board engine's verdict on the move.

use mastra_contracts::factory_phase_outcomes::{PendingPhaseOutcome, pending_phase_outcome};
use serde::Serialize;
use serde_json::Value;

use crate::board::{Board, Boards};
use crate::factory_contract::work_item_branch_source;
use crate::relocate::DEFAULT_BOARD;
use crate::store::DependencyError;

/// The name the original's `FactoryRuleRejectedError` carries.
pub const REJECTED_ERROR_NAME: &str = "FactoryRuleRejectedError";

/// Linked cards read per lookup (`listLinked({ limit: 100 })`).
const LINKED_LIMIT: usize = 100;

/// Attempts before a run of stale refusals or conflicts surfaces (`attempt < 3`).
const MAX_ATTEMPTS: u32 = 3;

/// The binding that ended a run: who acts, on which card.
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
    /// The card as stored, `None` when it does not exist.
    fn get_card(&self, org_id: &str, id: &str) -> Result<Option<Value>, DependencyError>;
    fn list_linked(&self, card: &Value, limit: usize) -> Result<Vec<Value>, DependencyError>;
    /// Clears the card's `phaseOutcome` metadata, guarded by the revision.
    fn clear_phase_outcome(&self, args: &ClearPhaseOutcome<'_>) -> Result<(), DependencyError>;
}

/// The installed boards of a binding's project (`toBoardSource(deps.boards).load(binding)`).
pub trait BoardSource {
    fn load(&self, binding: &Binding<'_>) -> Result<Boards, DependencyError>;
}

pub trait PullRequestDiscovery {
    fn discover(&self, org_id: &str, factory_project_id: &str) -> Result<(), DependencyError>;
}

/// The pull-request predicates of the original (`hasPullRequest`, `reviewedOnLinkedCard`). They
/// read the card's sources and the linked cards' source kinds and phase outcomes, which belong to
/// the factory-contract and board-semantics slices and are supplied by the caller.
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
    /// The board engine refused the move. `settled` is false only for a stale refusal, which the
    /// card's next revision may clear.
    Rejected {
        code: String,
        message: String,
        settled: bool,
    },
    Malformed(&'static str),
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
    /// Pull request discovery, when the caller wires it (`deps.discoverPullRequests`).
    pub discover: Option<&'a dyn PullRequestDiscovery>,
}

/// Moves the card by the outcome its session reported on the phase it still sits in. `Ok(false)`
/// when the card is gone or holds no outcome for its phase.
pub fn apply_phase_outcome(
    deps: &OutcomeDeps<'_>,
    binding: &Binding<'_>,
) -> Result<bool, OutcomeError> {
    let mut attempt = 0_u32;
    loop {
        attempt += 1;
        let Some(card) = deps.store.get_card(binding.org_id, binding.work_item_id)? else {
            return Ok(false);
        };
        let board_id = card
            .get("board")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_BOARD);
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
}

/// What the review shortcut decided for this attempt.
enum ReviewStep {
    /// A linked pull request card already reviewed the phase, and the card's outcome was cleared.
    Settled,
    /// The clear raced another write; read the card again.
    Retry,
    /// No shortcut applies; the card moves through the board engine.
    Pass,
}

/// The review shortcut of `applyPhaseOutcome`: on a review phase with no pull request of its own,
/// a linked card that reviewed it settles the outcome without a move.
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

/// The stage the card holds, which names the outcome's identity.
fn held_stage(card: &Value) -> Result<&str, OutcomeError> {
    card.get("stages")
        .and_then(Value::as_array)
        .and_then(|stages| stages.first())
        .and_then(Value::as_str)
        .ok_or(OutcomeError::Malformed("card holds no stage"))
}

/// The board engine request that moves the card to the outcome's target phase.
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

/// The refusal the board engine gave: a stale refusal may clear on a retry, any other settles.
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

/// The phase is a working phase in the review seat (`isReviewPhase`).
fn is_review_phase(boards: &Boards, board_id: &str, stage: &str) -> bool {
    boards
        .get(board_id)
        .and_then(|board| board.role_for_phase(stage))
        == Some("review")
}

/// `reviewedOnLinkedCard`: a linked card whose parent is this card, whose source is a pull
/// request, and that has not been canceled on its board.
pub fn reviewed_on_linked_card(boards: &Boards, card: &Value, linked: &[Value]) -> bool {
    linked.iter().any(|linked| {
        linked.get("parentWorkItemId") == card.get("id")
            && is_pull_request_source(&work_item_branch_source(linked.get("externalSource")))
            && !is_canceled_card(boards, linked)
    })
}

/// `isPullRequestCard` of the source vocabulary (`github-pr`, `gitlab-pr`).
fn is_pull_request_source(source: &str) -> bool {
    matches!(source, "github-pr" | "gitlab-pr")
}

/// `isCanceledCard`: the card sits in its board's canceled terminal phase.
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

/// The card's board (`boardForWorkItem`).
fn board_id_of(card: &Value) -> &str {
    card.get("board")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_BOARD)
}

/// The board's first terminal phase (`Object.keys(board.phases).find(isTerminal)`).
fn first_terminal_phase(board: &Board) -> Option<&str> {
    board
        .phases()
        .iter()
        .find(|(_, phase)| phase.get("kind").and_then(Value::as_str) == Some("terminal"))
        .map(|(phase, _)| phase.as_str())
}
