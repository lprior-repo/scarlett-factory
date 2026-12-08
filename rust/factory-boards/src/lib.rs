//! Board semantics of `@mastra/factory`: compiled board definitions (`dist/boards/define-board.js`,
//! `buildBoard`) and the flow roles derived from them (`dist/boards/semantics.js`, `boardFlow`).
//! Also ports `project-boards.js` helpers: `isUntouchedReviewSeed`, `occupiedPhasesOf`,
//! `ownReviewBoard`, `toBoardSource`, and `NEW_PROJECT_SEED_ACTOR`.
//!
//! See `rust/MAP.md` § factory-boards for the validations that are not ported.

pub mod board;
pub mod decl;
mod exit_tool;
pub mod flow;
mod notices;
pub mod phase;
pub mod project_board_cache;
pub mod project_boards;
mod rules;
pub mod stored_board;
mod work_seed;

pub use board::{Board, BoardDefinitionError, BoardResult, SourceClosed};
pub use flow::{BoardFlow, PhaseRef, board_flow};
pub use phase::{Outcome, Phase, PhaseKind};
pub use project_board_cache::{
    BoardDescription, BoardDetails, BoardMigration, BoardSeed, BoardStorage, OccupiedPhases,
    OccupiedPhasesFn, ProjectBoardCache, ProjectBoardCacheOptions, ProjectSkills, Projects,
    ReleaseReviewCards, ReviewBoardInUse, Scope, StoredBoardRow, StoredPhaseRow,
};
pub use project_boards::{
    BoardRegistry, BoardSource, NEW_PROJECT_SEED_ACTOR, WorkItemLocation, is_untouched_review_seed,
    occupied_phases_of, own_review_board, to_board_source,
};
pub use stored_board::{
    MergedBoard, StoredBoard, StoredPhase, code_behaviour_conflicts, compile_stored_board,
    merge_code_behaviour, stored_board_config,
};
pub use work_seed::work_seed_with_triage;
