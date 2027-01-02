use crate::boards::board::{Board, BoardResult};
use crate::boards::stored_board::{StoredBoard, StoredPhase, compile_stored_board};
use crate::boards::work_seed::{names, phase, runner, working};

pub const REVIEW_BOARD_KEY: &str = "review";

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
            position: match i32::try_from(position) {
                Ok(position) => position,
                Err(_) => i32::MAX,
            },
            ..phase
        })
        .collect(),
    }
}

pub fn review_board() -> BoardResult<Board> {
    compile_stored_board(&review_seed(), None)
}
