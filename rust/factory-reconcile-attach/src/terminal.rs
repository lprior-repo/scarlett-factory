//! `workItemPhaseSemantics(boardSource.forProject(item), item)?.kind === "terminal"`
//! (`boards/semantics.js`): whether a card's single phase is terminal on its installed board.

use factory_reconcile::card::Card;

use crate::host::BoardSource;

/// The board a work item sits on when it names none (`boardForWorkItem`).
const DEFAULT_BOARD: &str = "work";

/// The terminal check over the installed boards. A card with several phases, a board that is not
/// installed, or a phase the board does not declare is not terminal.
pub struct BoardTerminal<B> {
    boards: B,
}

impl<B> BoardTerminal<B> {
    pub fn new(boards: B) -> Self {
        Self { boards }
    }
}

impl<B: BoardSource> crate::host::TerminalPhase for BoardTerminal<B> {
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
