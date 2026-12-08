//! Project board helpers from `dist/boards/project-boards.js`.
//!
//! Ports `isUntouchedReviewSeed`, `occupiedPhasesOf`, `ownReviewBoard`, `toBoardSource`, and
//! the `NEW_PROJECT_SEED_ACTOR` constant. The `ProjectBoardCache` class lives in
//! `project_board_cache`.

use std::rc::Rc;
use std::sync::OnceLock;

use crate::registry::BoardRegistry;
use crate::stored_board::{StoredBoard, StoredPhase};

/// A work item's board and stages, as `boardForWorkItem` derives from the stored item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItemLocation {
    /// The board key this item is on.
    pub board: String,
    /// The phases (stages) this item is in.
    pub stages: Vec<String>,
}

/// The creator Factory records on the Work board it stores in a project as the project is
/// created: that board is today's Work, and reset gives it back. Any other Work row Factory
/// stored is the one with Triage. Only Factory writes this id; a person's writes carry their
/// user id.
pub const NEW_PROJECT_SEED_ACTOR: &str = "factory:new-project";

/// The phases every release seeded the Review board with (`REVIEW_SEED_PHASES` of the original):
/// the key, name and kind of each phase of the Review board's definition; only runners and tools
/// changed between releases.
fn review_seed() -> &'static StoredBoard {
    static SEED: OnceLock<StoredBoard> = OnceLock::new();
    SEED.get_or_init(crate::review_board::review_seed)
}

/// Whether `row` is the Review board as Factory seeded it: written once by Factory, never
/// revised, and shaped like the seed. The actor alone is not proof, as any caller can pass it.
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

/// Reads the phases cards sit in on each of a project's boards, for `occupiedPhases`.
/// Returns `None` while cards from before the work-item split are still being copied
/// (`legacy_backfill_pending`). Otherwise returns the board keys and the set of occupied phases
/// on each, both in first-seen order like the original's `Map` of `Set`s.
pub fn occupied_phases_of(
    legacy_backfill_pending: bool,
    work_items: &[WorkItemLocation],
) -> Option<Vec<(String, Vec<String>)>> {
    if legacy_backfill_pending {
        return None;
    }

    let mut occupied: Vec<(String, Vec<String>)> = Vec::new();
    for item in work_items {
        let at = match occupied.iter().position(|(board, _)| *board == item.board) {
            Some(at) => at,
            None => {
                occupied.push((item.board.clone(), Vec::new()));
                occupied.len() - 1
            }
        };
        for stage in &item.stages {
            if !occupied[at].1.contains(stage) {
                occupied[at].1.push(stage.clone());
            }
        }
    }

    Some(occupied)
}

/// Whether a project has a board of its own under `review`: a stored row other than the
/// seed an earlier release left behind. Cards stored on it are its own; anywhere else they
/// are the retired Review board's.
///
/// When `stored` is false, only checks whether the code registry has a board named `review`.
/// When `stored` is true (default), checks whether there is a stored row for `review` that
/// is not the untouched seed.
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

/// The boards every project is served until its own load: `toBoardSource` over a fixed registry.
/// (A `ProjectBoardCache` is the per-project source; see `project_board_cache`.)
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

/// Accepts a fixed registry (tests, standalone services) and wraps it in a source that serves it
/// for every project. Without one the original installs `createBoardRegistry()`, which needs the
/// `workBoard` constant; this port serves an empty registry instead (see `rust/MAP.md`).
pub fn to_board_source(boards: Option<Rc<BoardRegistry>>) -> BoardSource {
    BoardSource {
        code_registry: boards.unwrap_or_default(),
    }
}
