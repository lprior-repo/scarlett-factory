//! `boardRegistryOf` of `dist/boards/registry.js`: exactly the given boards, in order, by id.
//! The original's `createBoardRegistry` (Work always installed, built-in id clashes refused) is
//! not ported: it needs the `workBoard` constant (see `rust/MAP.md`).

use std::rc::Rc;

use crate::board::Board;

/// A registry of boards in insertion order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardRegistry {
    boards: Vec<Rc<Board>>,
}

impl BoardRegistry {
    /// `boardRegistryOf(boards)`; a repeated board id is refused with the original's message.
    pub fn of(boards: Vec<Rc<Board>>) -> Result<Self, String> {
        for (index, board) in boards.iter().enumerate() {
            if boards[..index].iter().any(|seen| seen.id() == board.id()) {
                return Err(format!(
                    "MastraFactory: duplicate board id '{}' in 'boards'.",
                    board.id()
                ));
            }
        }
        Ok(Self { boards })
    }

    pub fn get(&self, id: &str) -> Option<&Rc<Board>> {
        self.boards.iter().find(|board| board.id() == id)
    }

    pub fn has(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    pub fn len(&self) -> usize {
        self.boards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.boards.is_empty()
    }

    /// The boards in registry order.
    pub fn values(&self) -> impl Iterator<Item = &Rc<Board>> {
        self.boards.iter()
    }
}
