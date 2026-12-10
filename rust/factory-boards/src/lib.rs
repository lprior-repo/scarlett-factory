//! Board semantics of `@mastra/factory`: compiled board definitions (`dist/boards/define-board.js`,
//! `buildBoard`) and the flow roles derived from them (`dist/boards/semantics.js`, `boardFlow`).
//! Also ports `project-boards.js` helpers: `isUntouchedReviewSeed`, `occupiedPhasesOf`,
//! `ownReviewBoard`, `toBoardSource`, and `NEW_PROJECT_SEED_ACTOR`.
//!
//! See `rust/MAP.md` § factory-boards for the validations that are not ported.

pub mod board;
pub mod board_definition;
pub mod decl;
pub mod event_move;
mod exit_tool;
pub mod flow;
pub mod intake_order;
pub mod intake_routing;
pub mod landing;
mod notices;
pub mod phase;
pub mod project_board_cache;
pub mod project_boards;
pub mod registry;
pub mod review_board;
mod rules;
pub mod semantics;
mod skill_problems;
pub mod stored_board;
mod work_seed;

pub use board::{Board, BoardDefinitionError, BoardResult, SourceClosed};
pub use board_definition::board_definition_of;
pub use flow::{BoardFlow, PhaseRef, board_flow};
pub use landing::{landing_phase, placement_takes_card, resume_landing_phase};
pub use phase::{Outcome, Phase, PhaseKind};
pub use project_board_cache::{
    BoardDescription, BoardDetails, BoardStorage, CodeBoard, ForProject, ProjectBoardCache,
    ProjectBoardCacheOptions, ProjectSkills, Projects, Scope,
};
pub use project_boards::{
    BoardSource, NEW_PROJECT_SEED_ACTOR, WorkItemLocation, is_untouched_review_seed,
    occupied_phases_of, own_review_board, to_board_source,
};
pub use registry::BoardRegistry;
pub use skill_problems::{find_board_skill_problems, resolve_local_factory_skills_path};
pub use stored_board::{
    MergedBoard, StoredBoard, StoredPhase, code_behaviour_conflicts, compile_stored_board,
    merge_code_behaviour, stored_board_config,
};
pub use work_seed::work_seed_with_triage;
