//! Port of `boardFlow` (`dist/boards/semantics.js`): the phases a board's pull request loop runs
//! through, derived from what each phase declares rather than from its key.

use crate::board::Board;
use crate::phase::PhaseKind;

/// A completion or cancellation target with the phase's display title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseRef {
    pub phase: String,
    pub title: String,
}

/// The flow roles of one board. Optional fields are absent exactly where the original omits its key.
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

/// Whether a working phase grants `tool` in the review seat.
fn grants(phase: &crate::phase::Phase, tool: &str) -> bool {
    phase.kind == PhaseKind::Working
        && phase.runner_context.as_deref() == Some("review")
        && phase.tools.iter().any(|granted| granted == tool)
}

/// Derives the flow roles of `board`, mirroring `boardFlow` step for step.
pub fn board_flow(board: &Board) -> BoardFlow {
    let phases = board.phases();
    let pull_request_review = phases
        .iter()
        .find(|phase| grants(phase, "factory_review_source"))
        .map(|phase| phase.key.as_str());
    let self_review = phases
        .iter()
        .find(|phase| {
            Some(phase.key.as_str()) != pull_request_review
                && grants(phase, "factory_record_review_verdict")
                && !grants(phase, "factory_review_source")
        })
        .map(|phase| phase.key.as_str());
    let handoff = self_review.or(pull_request_review);
    let build = handoff.and_then(|handoff| {
        phases
            .iter()
            .rev()
            .find(|phase| {
                phase.kind == PhaseKind::Working
                    && Some(phase.key.as_str()) != pull_request_review
                    && Some(phase.key.as_str()) != self_review
                    && board.allows_transition(&phase.key, handoff)
            })
            .map(|phase| phase.key.as_str())
    });
    let build_role = build.and_then(|build| board.role_for_phase(build));
    let triage = build.and_then(|build| {
        phases
            .iter()
            .find(|phase| {
                phase.kind == PhaseKind::Working
                    && phase.key != build
                    && phase.runner_context.as_deref() != Some("review")
                    && phase.runner_context.as_deref() != build_role
            })
            .map(|phase| phase.key.as_str())
    });
    let terminals: Vec<&str> = phases
        .iter()
        .filter(|phase| phase.kind == PhaseKind::Terminal)
        .map(|phase| phase.key.as_str())
        .collect();
    let closure = board.source_closed();
    let completed = closure
        .map(|closed| closed.completed.as_str())
        .or_else(|| terminals.first().copied());
    let canceled = closure
        .map(|closed| closed.canceled.as_str())
        .or_else(|| {
            terminals
                .iter()
                .copied()
                .find(|key| Some(*key) != completed)
        })
        .or(completed);
    let reference = |phase: &str| PhaseRef {
        phase: phase.to_owned(),
        title: board
            .phase(phase)
            .map(|p| p.name.clone())
            .unwrap_or_default(),
    };
    BoardFlow {
        initial_phase: board.initial_phase().to_owned(),
        completed: completed.map(reference),
        canceled: canceled.map(reference),
        triage: triage.map(str::to_owned),
        pull_request_review: pull_request_review.map(str::to_owned),
        self_review: self_review.map(str::to_owned),
        build: build.map(str::to_owned),
        build_role: build_role.map(str::to_owned),
    }
}
