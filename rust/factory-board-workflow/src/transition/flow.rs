//! The roles a board's phases play (`boardFlow`): which phase triages, builds, and
//! reviews. Order-dependent: `find` takes the first declared match, `findLast` the last.

use super::board::{PhaseKind, TransitionBoard};

/// A phase reference with its display title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseRef {
    pub phase: String,
    pub title: String,
}

/// The phase roles of one board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardFlow {
    pub initial_phase: String,
    pub completed: Option<PhaseRef>,
    pub canceled: Option<PhaseRef>,
    pub triage: Option<String>,
    pub pull_request_review: Option<String>,
    pub self_review: Option<String>,
    pub build: Option<String>,
    pub build_role: Option<String>,
}

const REVIEW_CONTEXT: &str = "review";
const REVIEW_SOURCE_TOOL: &str = "factory_review_source";
const RECORD_VERDICT_TOOL: &str = "factory_record_review_verdict";

/// Derives a board's phase roles (`boardFlow`).
pub fn board_flow(board: &TransitionBoard) -> BoardFlow {
    let pull_request_review = first_key(board, |_, phase| grants(phase, REVIEW_SOURCE_TOOL));
    let self_review = first_key(board, |key, phase| {
        Some(key) != pull_request_review.as_deref()
            && grants(phase, RECORD_VERDICT_TOOL)
            && !grants(phase, REVIEW_SOURCE_TOOL)
    });
    let handoff = self_review.clone().or_else(|| pull_request_review.clone());
    let build = handoff.as_deref().and_then(|handoff| {
        build_phase(
            board,
            handoff,
            pull_request_review.as_deref(),
            self_review.as_deref(),
        )
    });
    let build_role = build
        .as_deref()
        .and_then(|key| board.role_for_phase(key))
        .map(str::to_owned);
    let triage = build.as_deref().and_then(|build_key| {
        first_key(board, |key, phase| {
            phase.kind == PhaseKind::Working
                && key != build_key
                && phase.context.as_deref() != Some(REVIEW_CONTEXT)
                && phase.context.as_deref() != build_role.as_deref()
        })
    });
    let (completed, canceled) = outcome_phases(board);
    BoardFlow {
        initial_phase: board.initial_phase.clone(),
        completed: completed.map(|phase| phase_ref(board, phase)),
        canceled: canceled.map(|phase| phase_ref(board, phase)),
        triage,
        pull_request_review,
        self_review,
        build,
        build_role,
    }
}

/// The working phase that hands the card off to review, where its build runs.
fn build_phase(
    board: &TransitionBoard,
    handoff: &str,
    pull_request_review: Option<&str>,
    self_review: Option<&str>,
) -> Option<String> {
    board.phases.iter().rev().find_map(|(key, phase)| {
        (phase.kind == PhaseKind::Working
            && Some(key.as_str()) != pull_request_review
            && Some(key.as_str()) != self_review
            && board.allows_transition(key, handoff))
        .then(|| key.clone())
    })
}

/// The completed and canceled phases: the source's closed phases, else the board's terminal ones.
fn outcome_phases(board: &TransitionBoard) -> (Option<String>, Option<String>) {
    let terminals: Vec<&str> = board
        .phases
        .iter()
        .filter(|(_, phase)| phase.kind == PhaseKind::Terminal)
        .map(|(key, _)| key.as_str())
        .collect();
    let completed = board
        .source_closed
        .as_ref()
        .map(|closed| closed.completed.clone())
        .or_else(|| terminals.first().map(|key| (*key).to_owned()));
    let canceled = board
        .source_closed
        .as_ref()
        .map(|closed| closed.canceled.clone())
        .or_else(|| {
            terminals
                .iter()
                .find(|key| Some(**key) != completed.as_deref())
                .map(|key| (*key).to_owned())
        })
        .or_else(|| completed.clone());
    (completed, canceled)
}

fn grants(phase: &super::board::Phase, tool: &str) -> bool {
    phase.kind == PhaseKind::Working
        && phase.context.as_deref() == Some(REVIEW_CONTEXT)
        && phase.tools.iter().any(|granted| granted == tool)
}

fn first_key(
    board: &TransitionBoard,
    matches: impl Fn(&str, &super::board::Phase) -> bool,
) -> Option<String> {
    board
        .phases
        .iter()
        .find(|(key, phase)| matches(key, phase))
        .map(|(key, _)| key.clone())
}

fn phase_ref(board: &TransitionBoard, phase: String) -> PhaseRef {
    let title = board
        .phase(&phase)
        .map(|p| p.name.clone())
        .unwrap_or_default();
    PhaseRef { phase, title }
}
