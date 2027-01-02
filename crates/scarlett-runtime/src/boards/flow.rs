use crate::boards::board::Board;
use crate::boards::phase::PhaseKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseRef {
    pub phase: String,
    pub title: String,
}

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

fn grants(phase: &crate::boards::phase::Phase, tool: &str) -> bool {
    phase.kind == PhaseKind::Working
        && phase.role() == Some("review")
        && phase.tools.iter().any(|granted| granted == tool)
}

struct ReviewRoles<'a> {
    pull_request_review: Option<&'a str>,
    self_review: Option<&'a str>,
    build: Option<&'a str>,
    build_role: Option<&'a str>,
}

fn review_roles(board: &Board) -> ReviewRoles<'_> {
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
    ReviewRoles {
        pull_request_review,
        self_review,
        build,
        build_role,
    }
}

fn triage_phase<'a>(
    board: &'a Board,
    build: Option<&str>,
    build_role: Option<&str>,
) -> Option<&'a str> {
    build.and_then(|build| {
        board
            .phases()
            .iter()
            .find(|phase| {
                phase.kind == PhaseKind::Working
                    && phase.key != build
                    && phase.role() != Some("review")
                    && phase.role() != build_role
            })
            .map(|phase| phase.key.as_str())
    })
}

fn terminal_targets(board: &Board) -> (Option<&str>, Option<&str>) {
    let terminals: Vec<&str> = board
        .phases()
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
    (completed, canceled)
}

pub fn board_flow(board: &Board) -> BoardFlow {
    let roles = review_roles(board);
    let triage = triage_phase(board, roles.build, roles.build_role);
    let (completed, canceled) = terminal_targets(board);
    let reference = |phase: &str| PhaseRef {
        phase: phase.to_owned(),
        title: match board.phase(phase) {
            Some(p) => p.name.clone(),
            None => String::new(),
        },
    };
    BoardFlow {
        initial_phase: board.initial_phase().to_owned(),
        completed: completed.map(reference),
        canceled: canceled.map(reference),
        triage: triage.map(str::to_owned),
        pull_request_review: roles.pull_request_review.map(str::to_owned),
        self_review: roles.self_review.map(str::to_owned),
        build: roles.build.map(str::to_owned),
        build_role: roles.build_role.map(str::to_owned),
    }
}
