use crate::boards::board::Board;
use crate::boards::flow::board_flow;
use crate::boards::phase::PhaseKind;

pub fn landing_phase<'a>(board: &'a Board, phase: Option<&'a str>) -> &'a str {
    match phase {
        Some(phase) if board.phase_kind(phase).is_some() && !board.is_terminal(phase) => phase,
        _ => board.initial_phase(),
    }
}

pub fn placement_takes_card(
    board: &Board,
    phase: &str,
    card_source_kind: Option<&str>,
    carries_pull_request: bool,
) -> bool {
    let flow = board_flow(board);
    let Some(review) = flow.pull_request_review.as_deref() else {
        return true;
    };
    if card_source_kind != Some("pull_request") {
        if flow.build.is_none() {
            return false;
        }
        return phase != review || carries_pull_request;
    }
    phase == review || board.phase_kind(phase) != Some(PhaseKind::Working)
}

pub fn resume_landing_phase<'a>(
    board: &'a Board,
    phase: Option<&'a str>,
    card_source_kind: Option<&str>,
    carries_pull_request: bool,
) -> &'a str {
    let landing = landing_phase(board, phase);
    if placement_takes_card(board, landing, card_source_kind, carries_pull_request) {
        landing
    } else {
        board.initial_phase()
    }
}
