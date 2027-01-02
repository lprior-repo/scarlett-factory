use std::rc::Rc;
use std::sync::OnceLock;

use crate::boards::registry::BoardRegistry;
use crate::boards::stored_board::{StoredBoard, StoredPhase};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItemLocation {
    pub board: String,
    pub stages: Vec<String>,
}

pub const NEW_PROJECT_SEED_ACTOR: &str = "factory:new-project";

fn review_seed() -> &'static StoredBoard {
    static SEED: OnceLock<StoredBoard> = OnceLock::new();
    SEED.get_or_init(crate::boards::review_board::review_seed)
}

pub fn is_untouched_review_seed(row: &StoredBoard) -> bool {
    let seed = review_seed();
    if row.revision != seed.revision || row.created_by != seed.created_by {
        return false;
    }
    if row.updated_by != seed.updated_by || row.name != seed.name {
        return false;
    }
    let mut phases: Vec<&StoredPhase> = row.phases.iter().collect();
    phases.sort_by_key(|phase| phase.position);
    phases.len() == seed.phases.len()
        && phases.iter().zip(&seed.phases).all(|(phase, expected)| {
            phase.key == expected.key && phase.name == expected.name && phase.kind == expected.kind
        })
}

pub fn occupied_phases_of(
    older_backfill_pending: bool,
    work_items: &[WorkItemLocation],
) -> Option<Vec<(String, Vec<String>)>> {
    if older_backfill_pending {
        return None;
    }

    let mut occupied: Vec<(String, Vec<String>)> = Vec::new();
    for item in work_items {
        let mut found = false;
        for (board, stages) in occupied.iter_mut() {
            if *board == item.board {
                add_stages(stages, &item.stages);
                found = true;
                break;
            }
        }
        if !found {
            let mut stages = Vec::new();
            add_stages(&mut stages, &item.stages);
            occupied.push((item.board.clone(), stages));
        }
    }

    Some(occupied)
}

fn add_stages(stages: &mut Vec<String>, additions: &[String]) {
    for stage in additions {
        if !stages.contains(stage) {
            stages.push(stage.clone());
        }
    }
}

pub fn own_review_board(
    code_registry_has_review: bool,
    stored: bool,
    row: Option<&StoredBoard>,
) -> bool {
    if !stored {
        return code_registry_has_review;
    }

    match row {
        None => false,
        Some(board) => !is_untouched_review_seed(board),
    }
}

#[derive(Debug, Clone)]
pub struct BoardSource {
    code_registry: Rc<BoardRegistry>,
}

impl BoardSource {
    pub fn code_registry(&self) -> &Rc<BoardRegistry> {
        &self.code_registry
    }

    pub fn load(&self) -> Rc<BoardRegistry> {
        Rc::clone(&self.code_registry)
    }

    pub fn for_project(&self) -> Rc<BoardRegistry> {
        Rc::clone(&self.code_registry)
    }
}

pub fn to_board_source(boards: Option<Rc<BoardRegistry>>) -> BoardSource {
    BoardSource {
        code_registry: match boards {
            Some(boards) => boards,
            None => Rc::default(),
        },
    }
}
