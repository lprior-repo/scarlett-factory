//! Compiling a project's stored rows into the boards it is served (`#compile` of the original).

use std::collections::HashSet;
use std::rc::Rc;

use super::cache::Inner;
use super::types::{BoardDescription, BoardDetails, DetailsSource, Scope};
use crate::board::Board;
use crate::project_boards::is_untouched_review_seed;
use crate::registry::BoardRegistry;
use crate::review_board::REVIEW_BOARD_KEY;
use crate::skill_problems::find_board_skill_problems;
use crate::stored_board::{StoredBoard, compile_stored_board, merge_code_behaviour};

/// The details of the boards being compiled, in the insertion order of a JS `Map`.
struct DetailsMap(Vec<(String, BoardDetails)>);

impl DetailsMap {
    fn delete(&mut self, key: &str) {
        self.0.retain(|(known, _)| known != key);
    }

    fn set(&mut self, key: &str, details: BoardDetails) {
        match self.0.iter_mut().find(|(known, _)| known == key) {
            Some(slot) => slot.1 = details,
            None => self.0.push((key.to_owned(), details)),
        }
    }
}

struct Compiling<'a> {
    inner: &'a Inner,
    scope: &'a Scope,
    rows: &'a [StoredBoard],
    project_skills: &'a HashSet<String>,
    details: DetailsMap,
    problems: Vec<String>,
    boards: Vec<Rc<Board>>,
}

impl Inner {
    pub(super) fn compile(
        &self,
        scope: &Scope,
        rows: &[StoredBoard],
        review_in_use: bool,
        project_skills: &HashSet<String>,
    ) -> Result<BoardDescription, String> {
        let mut run = Compiling {
            inner: self,
            scope,
            rows,
            project_skills,
            details: DetailsMap(self.code_details.clone()),
            problems: Vec::new(),
            boards: Vec::new(),
        };
        run.code_boards();
        let owns_review = run
            .row(REVIEW_BOARD_KEY)
            .is_some_and(|row| !is_untouched_review_seed(row));
        if review_in_use && !owns_review {
            run.boards.push(Rc::clone(&self.review_board));
            let details = BoardDetails {
                source: DetailsSource::Builtin,
                editable: false,
                problems: Vec::new(),
            };
            run.details.set(self.review_board.id(), details);
        }
        run.stored_boards(owns_review);
        Ok(BoardDescription {
            registry: Rc::new(BoardRegistry::of(run.boards)?),
            details: run.details.0,
            problems: run.problems,
        })
    }
}

impl Compiling<'_> {
    /// The stored row of `key`; a later row of the same key wins, as in the original's map.
    fn row(&self, key: &str) -> Option<&StoredBoard> {
        self.rows.iter().rev().find(|row| row.key == key)
    }

    fn skill_problems(&self, board: &Board) -> Vec<String> {
        find_board_skill_problems(
            board,
            &self.inner.cfg.code_skills,
            self.inner.cfg.local_skills_root.as_deref(),
            self.project_skills,
        )
    }

    fn report(&mut self, row: &StoredBoard, messages: Vec<String>) {
        for message in &messages {
            let key = format!(
                "row:{}:{}:{}:{message}",
                self.scope.key(),
                row.key,
                row.revision
            );
            let text = format!("{message} (project {})", self.scope.factory_project_id);
            self.inner.warn_once(key, &text, false);
        }
        self.problems.extend(messages);
    }

    fn code_boards(&mut self) {
        for code in &self.inner.code_boards {
            let id = code.board.id();
            let Some(row) = self.row(id) else {
                self.details.delete(id);
                if !self.inner.state.borrow().seeded.contains(&self.scope.key()) {
                    self.problems.push(format!(
                        "Board \"{id}\" isn't stored in this project yet; Factory stores it on the next load."
                    ));
                }
                continue;
            };
            if id == REVIEW_BOARD_KEY && is_untouched_review_seed(row) {
                self.details.delete(id);
                continue;
            }
            let row = row.clone();
            match merge_code_behaviour(&row, &code.board) {
                Err(error) => self.report(&row, vec![could_not_load(&row.key, error.message())]),
                Ok(merged) => self.merged(&row, code.board.id(), merged.board, merged.problems),
            }
        }
    }

    fn merged(&mut self, row: &StoredBoard, id: &str, board: Board, problems: Vec<String>) {
        self.report(row, problems.clone());
        let mut all = problems;
        all.extend(self.skill_problems(&board));
        let details = self
            .details
            .0
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, known)| known.clone())
            .or_else(|| {
                self.inner
                    .code_details
                    .iter()
                    .find(|(key, _)| key == id)
                    .map(|(_, known)| known.clone())
            });
        if let Some(known) = details {
            self.details.set(
                id,
                BoardDetails {
                    problems: all,
                    ..known
                },
            );
        }
        self.boards.push(Rc::new(board));
    }

    fn stored_boards(&mut self, owns_review: bool) {
        for row in self.rows {
            if self.inner.code_registry.has(&row.key) {
                continue;
            }
            if row.key == REVIEW_BOARD_KEY && !owns_review {
                continue;
            }
            match compile_stored_board(row, None) {
                Err(error) => self.report(row, vec![could_not_load(&row.key, error.message())]),
                Ok(board) => {
                    let details = BoardDetails {
                        source: DetailsSource::Stored,
                        editable: true,
                        problems: self.skill_problems(&board),
                    };
                    self.details.set(&row.key, details);
                    self.boards.push(Rc::new(board));
                }
            }
        }
    }
}

fn could_not_load(key: &str, message: &str) -> String {
    format!("Board '{key}' could not be loaded: {message}")
}
