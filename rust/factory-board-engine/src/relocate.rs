//! Putting one card on another board (`boards/relocate.js` `moveCardToBoard`): which cards may
//! move, where they land, and the writes that move them. The store and board registry are traits.

use serde_json::{Map, Value};

use crate::board::{Board, Boards};
use crate::store::DependencyError;

/// Rows that predate persisted boards sit on Work.
pub const DEFAULT_BOARD: &str = "work";

/// The role whose session marks a legacy planner on a Work card in Planning.
const LEGACY_PLAN_ROLE: &str = "plan";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    Moved,
    Unchanged,
    Skipped,
}

impl MoveOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Moved => "moved",
            Self::Unchanged => "unchanged",
            Self::Skipped => "skipped",
        }
    }
}

/// Boards by id, as the original's board registry reads them.
pub trait BoardRegistry {
    fn board(&self, id: &str) -> Option<&Board>;
}

impl BoardRegistry for Boards {
    fn board(&self, id: &str) -> Option<&Board> {
        self.get(id)
    }
}

/// The guarded board write: the row must still hold `expected_revision` and `expected_board`.
pub struct BoardUpdate<'a> {
    pub org_id: &'a str,
    pub id: &'a str,
    pub user_id: &'a str,
    pub board: &'a str,
    pub stage: &'a str,
    pub expected_revision: u64,
    pub expected_board: Option<&'a str>,
}

pub struct SupersedeDecisions<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
}

/// The work-item writes a move makes. `supersede_decisions` stamps the original's `new Date()`
/// itself: the caller supplies the clock.
pub trait WorkItemStore {
    /// `Ok(false)` when the guarded write matched no row.
    fn update_board(&self, update: &BoardUpdate<'_>) -> Result<bool, DependencyError>;
    fn supersede_decisions(&self, args: &SupersedeDecisions<'_>) -> Result<(), DependencyError>;
}

/// The card as the move reads it.
pub struct CardSnapshot<'a> {
    pub org_id: &'a str,
    pub id: &'a str,
    pub factory_project_id: &'a str,
    pub revision: u64,
    /// `None` for a row that predates persisted boards (reads as Work).
    pub board: Option<&'a str>,
    pub stages: &'a [String],
    /// Session keys of the card. Only key presence matters: a `null` value still counts.
    pub sessions: &'a Map<String, Value>,
}

/// `effectiveBoard(item)`: the board a card sits on, Work for rows that predate boards.
pub fn effective_board<'a>(card: &CardSnapshot<'a>) -> &'a str {
    card.board.unwrap_or(DEFAULT_BOARD)
}

/// Put one card on `target_board`, at `target_stage` or the board's initial phase.
pub fn move_card_to_board<W: WorkItemStore, R: BoardRegistry>(
    store: &W,
    boards: &R,
    user_id: &str,
    card: &CardSnapshot<'_>,
    target_board: &str,
    target_stage: Option<&str>,
) -> Result<MoveOutcome, DependencyError> {
    let Some(target) = boards.board(target_board) else {
        return Ok(MoveOutcome::Unchanged);
    };
    if let Some(stage) = target_stage
        && !target.phases().contains_key(stage)
    {
        return Ok(MoveOutcome::Unchanged);
    }
    let stage = match target_stage {
        Some(stage) => stage,
        None => target
            .initial_phase()
            .ok_or_else(|| DependencyError::Failed("target board has no initial phase".into()))?,
    };
    let current_board = effective_board(card);
    if current_board == target_board
        && (target_stage.is_none() || (card.stages.len() == 1 && card.stages[0] == stage))
    {
        return Ok(MoveOutcome::Unchanged);
    }
    let Some(current) = boards.board(current_board) else {
        return Ok(MoveOutcome::Skipped);
    };
    if !card
        .stages
        .iter()
        .all(|held| may_leave_stage(current, current_board, held, card.sessions))
    {
        return Ok(MoveOutcome::Skipped);
    }
    if !update_board(store, user_id, card, target_board, stage)? {
        return Ok(MoveOutcome::Skipped);
    }
    supersede_moved(store, card)
}

/// The optimistic board write. `false` when the store refused it or another write won the card.
fn update_board<W: WorkItemStore>(
    store: &W,
    user_id: &str,
    card: &CardSnapshot<'_>,
    target_board: &str,
    stage: &str,
) -> Result<bool, DependencyError> {
    match store.update_board(&BoardUpdate {
        org_id: card.org_id,
        id: card.id,
        user_id,
        board: target_board,
        stage,
        expected_revision: card.revision,
        expected_board: card.board,
    }) {
        Ok(written) => Ok(written),
        Err(DependencyError::Conflict) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The decision supersede that follows a written move.
fn supersede_moved<W: WorkItemStore>(
    store: &W,
    card: &CardSnapshot<'_>,
) -> Result<MoveOutcome, DependencyError> {
    match store.supersede_decisions(&SupersedeDecisions {
        org_id: card.org_id,
        factory_project_id: card.factory_project_id,
        work_item_id: card.id,
    }) {
        Ok(()) => Ok(MoveOutcome::Moved),
        Err(DependencyError::Conflict) => Ok(MoveOutcome::Skipped),
        Err(error) => Err(error),
    }
}

/// A held stage lets the card move when it is not terminal, no legacy planner sits in it, and
/// no session is attached to its role.
fn may_leave_stage(
    board: &Board,
    board_id: &str,
    stage: &str,
    sessions: &Map<String, Value>,
) -> bool {
    if board.phase_kind(stage) == Some("terminal") {
        return false;
    }
    if holds_legacy_planner(board_id, stage, sessions) {
        return false;
    }
    match board.role_for_phase(stage) {
        None => true,
        Some(role) => !sessions.contains_key(role),
    }
}

/// Whether a Work card in Planning still holds its planner under the old `plan` key.
fn holds_legacy_planner(board_id: &str, stage: &str, sessions: &Map<String, Value>) -> bool {
    board_id == DEFAULT_BOARD && stage == "planning" && sessions.contains_key(LEGACY_PLAN_ROLE)
}
