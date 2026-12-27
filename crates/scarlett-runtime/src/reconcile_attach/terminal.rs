use scarlett_core::reconcile::card::Card;

use crate::reconcile_attach::host::BoardSource;

const DEFAULT_BOARD: &str = "work";

pub struct BoardTerminal<B> {
    boards: B,
}

impl<B> BoardTerminal<B> {
    pub fn new(boards: B) -> Self {
        Self { boards }
    }
}

impl<B: BoardSource> crate::reconcile_attach::host::TerminalPhase for BoardTerminal<B> {
    fn is_terminal(&self, card: &Card) -> Result<bool, String> {
        let [stage] = card.stages.as_slice() else {
            return Ok(false);
        };
        let board_id = card.board.as_deref().unwrap_or(DEFAULT_BOARD);
        let Some(board) = self.boards.board(&card.factory_project_id, board_id) else {
            return Ok(false);
        };
        Ok(board.phase_kind(stage) == Some("terminal"))
    }
}
