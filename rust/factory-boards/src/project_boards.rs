//! Project board helpers from `dist/boards/project-boards.js`.
//!
//! Ports `isUntouchedReviewSeed`, `occupiedPhasesOf`, `ownReviewBoard`, `toBoardSource`, and
//! the `NEW_PROJECT_SEED_ACTOR` constant. The `ProjectBoardCache` class is not ported here:
//! it is stateful, async, and depends on storage, projects, and skill I/O owned by other
//! slices.

use std::collections::HashMap;

use crate::board::Board;
use crate::stored_board::StoredBoard;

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

/// The phases every release seeded the Review board with; only runners and tools changed
/// between them. Used by `is_untouched_review_seed` to detect the original seed.
const REVIEW_SEED_PHASE_KEYS: &[&str] = &["intake", "review", "done", "canceled"];
const REVIEW_SEED_PHASE_NAMES: &[&str] = &["Intake", "Reviewing", "Done", "Canceled"];
const REVIEW_SEED_PHASE_KINDS: &[&str] = &["resting", "working", "terminal", "terminal"];

/// Whether `row` is the Review board as Factory seeded it: written once by Factory, never
/// revised, and shaped like the seed. The actor alone is not proof, as any caller can pass it.
///
/// This checks: revision 1, created and updated by "factory", name "Review", and the same
/// four phases in order (by position). The phases are sorted by position before comparison.
pub fn is_untouched_review_seed(row: &StoredBoard) -> bool {
    if row.revision != 1 || row.created_by != "factory" {
        return false;
    }
    if row.updated_by != "factory" || row.name != "Review" {
        return false;
    }
    if row.phases.len() != REVIEW_SEED_PHASE_KEYS.len() {
        return false;
    }

    // Sort by position (the original sorts phases by position before comparing)
    let mut sorted = row.phases.clone();
    sorted.sort_by_key(|p| p.position);

    for (i, phase) in sorted.iter().enumerate() {
        if phase.key != REVIEW_SEED_PHASE_KEYS[i]
            || phase.name != REVIEW_SEED_PHASE_NAMES[i]
            || phase.kind != REVIEW_SEED_PHASE_KINDS[i]
        {
            return false;
        }
    }

    true
}

/// Reads the phases cards sit in on each of a project's boards, for `occupiedPhases`.
/// Returns `None` while cards from before the work-item split are still being copied
/// (`legacy_backfill_pending`). Otherwise returns a map from board key to the set of
/// occupied phases on that board.
pub fn occupied_phases_of(
    legacy_backfill_pending: bool,
    work_items: &[WorkItemLocation],
) -> Option<HashMap<String, Vec<String>>> {
    if legacy_backfill_pending {
        return None;
    }

    let mut occupied = HashMap::new();
    for item in work_items {
        let phases = occupied.entry(item.board.clone()).or_insert_with(Vec::new);
        for stage in &item.stages {
            if !phases.contains(stage) {
                phases.push(stage.clone());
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

/// A board registry: the original's `BoardRegistry` with `has` and iteration.
pub trait BoardRegistry {
    fn has(&self, id: &str) -> bool;
    fn get_board(&self, id: &str) -> Option<Board>;
    fn boards(&self) -> Vec<(String, Board)>;
    fn clone_box(&self) -> Box<dyn BoardRegistry>;
}

/// The board source trait: a registry that can be loaded for a project.
pub trait BoardSource {
    fn load(&self) -> Box<dyn BoardRegistry>;
    fn for_project(&self, project: &str) -> Box<dyn BoardRegistry>;
}

/// Accepts either a fixed registry (tests, standalone services) or a per-project source.
/// If `boards` is already a `BoardSource`, it is returned unchanged. Otherwise it is wrapped
/// in a source that returns the registry for every project.
pub fn to_board_source(boards: Option<Box<dyn BoardRegistry>>) -> Box<dyn BoardSource> {
    match boards {
        Some(reg) => Box::new(FixedBoardSource { registry: reg }),
        None => Box::new(FixedBoardSource {
            registry: Box::new(EmptyBoardRegistry {}),
        }),
    }
}

struct FixedBoardSource {
    registry: Box<dyn BoardRegistry>,
}

impl BoardSource for FixedBoardSource {
    fn load(&self) -> Box<dyn BoardRegistry> {
        self.registry.clone_box()
    }

    fn for_project(&self, _project: &str) -> Box<dyn BoardRegistry> {
        self.registry.clone_box()
    }
}

struct EmptyBoardRegistry {}

impl BoardRegistry for EmptyBoardRegistry {
    fn has(&self, _id: &str) -> bool {
        false
    }

    fn get_board(&self, _id: &str) -> Option<Board> {
        None
    }

    fn boards(&self) -> Vec<(String, Board)> {
        Vec::new()
    }

    fn clone_box(&self) -> Box<dyn BoardRegistry> {
        Box::new(Self {})
    }
}
