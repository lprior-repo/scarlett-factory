use std::rc::Rc;

use crate::board::Board;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardRegistry {
    boards: Vec<Rc<Board>>,
}

impl BoardRegistry {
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

    pub fn is_empty(&self) -> bool {
        self.boards.is_empty()
    }

    pub fn values(&self) -> impl Iterator<Item = &Rc<Board>> {
        self.boards.iter()
    }
}
