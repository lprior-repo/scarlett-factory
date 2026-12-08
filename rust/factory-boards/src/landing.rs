//! Port of the landing-phase helpers in `dist/boards/intake-routing.js`: where a card a route places
//! lands, and where a retry of a filing decision resumes it.

use crate::board::Board;
use crate::flow::board_flow;
use crate::phase::PhaseKind;

/// The phase a route's card lands in: its named phase while it exists and isn't terminal, else the
/// board's first.
pub fn landing_phase<'a>(board: &'a Board, phase: Option<&'a str>) -> &'a str {
    match phase {
        Some(phase) if board.phase_kind(phase).is_some() && !board.is_terminal(phase) => phase,
        _ => board.initial_phase(),
    }
}

/// Whether a card of `card_source_kind` can work in `phase` of `board`. A pull request's card may
/// sit in the review phase or any non-working phase. An issue's card needs a build phase, and may
/// not sit in the review phase unless it carries a pull request.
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

/// The phase a retry of a filing decision resumes its card into: the route's phase while the card
/// can work there, else the board's first phase.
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
