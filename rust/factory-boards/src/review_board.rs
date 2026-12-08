//! The retired Review board (`dist/boards/review.js`, `reviewBoard`), served only to projects that
//! still use it. Its definition is the seed every release stored for it; `review_board` compiles
//! that definition, so the two cannot drift apart.

use crate::board::{Board, BoardResult};
use crate::stored_board::{StoredBoard, StoredPhase, compile_stored_board};
use crate::work_seed::{names, phase, runner, working};

/// The key the Review board is stored under.
pub const REVIEW_BOARD_KEY: &str = "review";

/// `boardDefinitionOf(reviewBoard)`.
pub fn review_seed() -> StoredBoard {
    let reviewing = StoredPhase {
        tools: names(&["factory_record_review_verdict", "factory_review_source"]),
        ..working(
            "review",
            "Reviewing",
            runner("factory-review", "review"),
            &["intake", "done", "canceled"],
        )
    };
    StoredBoard {
        key: REVIEW_BOARD_KEY.to_owned(),
        name: "Review".to_owned(),
        revision: 1,
        created_by: "factory".to_owned(),
        updated_by: "factory".to_owned(),
        description: None,
        phases: vec![
            phase(
                "intake",
                "Intake",
                "resting",
                &["review", "done", "canceled"],
            ),
            reviewing,
            phase("done", "Done", "terminal", &["review"]),
            phase("canceled", "Canceled", "terminal", &["review"]),
        ]
        .into_iter()
        .enumerate()
        .map(|(position, phase)| StoredPhase {
            position: i32::try_from(position).unwrap_or(i32::MAX),
            ..phase
        })
        .collect(),
    }
}

/// `reviewBoard`, compiled from its definition.
pub fn review_board() -> BoardResult<Board> {
    compile_stored_board(&review_seed(), None)
}
