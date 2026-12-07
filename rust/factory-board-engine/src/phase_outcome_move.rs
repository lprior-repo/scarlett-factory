//! Moving a card by the outcome its session reported (`rules/phase-outcome-move.js`
//! `applyPhaseOutcome`): the pending outcome of the card's phase, the review shortcut when a
//! linked pull request card already reviewed it, and the board engine's verdict on the move.

use mastra_contracts::factory_phase_outcomes::pending_phase_outcome;
use serde::Serialize;
use serde_json::Value;

use crate::board::Boards;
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
    fn reviewed_on_linked_card(&self, card: &Value, linked: &[Value]) -> bool;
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
        let stage = card
            .get("stages")
            .and_then(Value::as_array)
            .and_then(|stages| stages.first())
            .and_then(Value::as_str)
            .ok_or(OutcomeError::Malformed("card holds no stage"))?;
        if !deps.links.has_pull_request(&card) && is_review_phase(&boards, board_id, pending.to) {
            let mut linked = deps.store.list_linked(&card, LINKED_LIMIT)?;
            if !deps.links.reviewed_on_linked_card(&card, &linked)
                && let Some(discover) = deps.discover
            {
                discover.discover(binding.org_id, binding.factory_project_id)?;
                linked = deps.store.list_linked(&card, LINKED_LIMIT)?;
            }
            if deps.links.reviewed_on_linked_card(&card, &linked) {
                let cleared = deps.store.clear_phase_outcome(&ClearPhaseOutcome {
                    org_id: binding.org_id,
                    id: binding.work_item_id,
                    user_id: &format!("agent:{}", binding.id),
                    expected_revision: revision_of(&card)?,
                });
                match cleared {
                    Ok(()) => return Ok(true),
                    Err(DependencyError::Conflict) if attempt < MAX_ATTEMPTS => continue,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        let request = MoveRequest {
            org_id: binding.org_id,
            factory_project_id: binding.factory_project_id,
            work_item_id: binding.work_item_id,
            board: board_id,
            stage: pending.to,
            expected_revision: revision_of(&card)?,
            actor: Actor {
                kind: "agent",
                binding_id: binding.id,
                role: binding.role,
            },
            ingress: Ingress {
                kind: "agent",
                identity: format!("{}:outcome:{}:{}", binding.id, stage, pending.at),
            },
            cause: format!("{}: {}", pending.label, pending.reason),
        };
        match deps.engine.request_move(&request)? {
            MoveResult::Accepted => return Ok(true),
            MoveResult::Rejected { code, reason } => {
                let stale = code == "stale";
                if stale && attempt < MAX_ATTEMPTS {
                    continue;
                }
                return Err(OutcomeError::Rejected {
                    message: format!(
                        "{code}: The board engine refused outcome {} ({}): {}",
                        pending.outcome, pending.label, reason
                    ),
                    code,
                    settled: !stale,
                });
            }
        }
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
