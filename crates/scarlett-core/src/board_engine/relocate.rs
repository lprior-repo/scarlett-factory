use serde_json::{Map, Value};

use crate::board_engine::board::{Board, Boards};
use crate::board_engine::store::DependencyError;

pub const DEFAULT_BOARD: &str = "work";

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
    match card.board {
        Some(board) => board,
        None => DEFAULT_BOARD,
    }
}
