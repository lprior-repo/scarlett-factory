//! Board semantics of `@mastra/factory`: compiled board definitions (`dist/boards/define-board.js`,
//! `buildBoard`) and the flow roles derived from them (`dist/boards/semantics.js`, `boardFlow`).
//!
//! See `rust/MAP.md` § factory-boards for the validations that are not ported.

pub mod board;
pub mod flow;

pub use board::{Board, BoardDefinitionError, BoardResult, Phase, PhaseKind, SourceClosed};
pub use flow::{BoardFlow, PhaseRef, board_flow};
