use super::actor::TransitionActor;
use super::board::TransitionBoard;
use super::flow::board_flow;
use super::request::TransitionRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autonomy {
    Arm,
    Disarm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentEffect {
    pub autonomy: Option<Autonomy>,
    pub consented_by: Option<String>,
}

pub fn consent_effect(
    request: &TransitionRequest,
    working: bool,
    human_move: bool,
) -> ConsentEffect {
    if request.event_route {
        return ConsentEffect {
            autonomy: Some(Autonomy::Disarm),
            consented_by: None,
        };
    }
    let autonomy = if !working {
        Some(Autonomy::Disarm)
    } else if human_move {
        Some(Autonomy::Arm)
    } else {
        None
    };
    let consented_by = matches!(
        request.actor,
        TransitionActor::Human { .. } | TransitionActor::Agent { .. }
    )
    .then(|| request.actor.id());
    ConsentEffect {
        autonomy,
        consented_by,
    }
}

pub fn accepts_work(
    board: &TransitionBoard,
    from_board: &TransitionBoard,
    from: &str,
    to: &str,
) -> bool {
    let Some(build_role) = board_flow(board).build_role else {
        return false;
    };
    if board.role_for_phase(to) != Some(build_role.as_str()) {
        return false;
    }
    let Some(from_phase) = from_board.phase(from) else {
        return false;
    };
    match from_phase.kind {
        super::board::PhaseKind::Terminal => false,
        super::board::PhaseKind::Resting => true,
        super::board::PhaseKind::Working => {
            let from_role = from_phase.context.as_deref();
            from_role != Some(build_role.as_str()) && from_role != Some("review")
        }
    }
}

pub fn stage_transition_message(
    from_stage: &str,
    to_stage: &str,
    boards: Option<(&str, &str)>,
) -> String {
    match boards {
        Some((from_board, to_board)) => format!(
            "This work was moved from the {from_stage} stage on the {from_board} board to the {to_stage} stage on the {to_board} board."
        ),
        None => format!("This work was moved from the {from_stage} stage to the {to_stage} stage."),
    }
}
