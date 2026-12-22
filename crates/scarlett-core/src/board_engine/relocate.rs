use serde_json::{Map, Value};

use crate::board_engine::board::{Board, Boards};
use crate::board_engine::store::DependencyError;

pub const DEFAULT_BOARD: &str = "work";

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

pub trait BoardRegistry {
    fn board(&self, id: &str) -> Option<&Board>;
}

impl BoardRegistry for Boards {
    fn board(&self, id: &str) -> Option<&Board> {
        self.get(id)
    }
}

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

pub trait WorkItemStore {
    fn update_board(&self, update: &BoardUpdate<'_>) -> Result<bool, DependencyError>;
    fn supersede_decisions(&self, args: &SupersedeDecisions<'_>) -> Result<(), DependencyError>;
}

pub struct CardSnapshot<'a> {
    pub org_id: &'a str,
    pub id: &'a str,
    pub factory_project_id: &'a str,
    pub revision: u64,
    pub board: Option<&'a str>,
    pub stages: &'a [String],
    pub sessions: &'a Map<String, Value>,
}

pub fn effective_board<'a>(card: &CardSnapshot<'a>) -> &'a str {
    card.board.unwrap_or(DEFAULT_BOARD)
}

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

fn holds_legacy_planner(board_id: &str, stage: &str, sessions: &Map<String, Value>) -> bool {
    board_id == DEFAULT_BOARD && stage == "planning" && sessions.contains_key(LEGACY_PLAN_ROLE)
}
