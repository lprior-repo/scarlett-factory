//! Who consents to a card's autonomy, the acceptance of work, and the stage message.

use super::actor::TransitionActor;
use super::board::TransitionBoard;
use super::flow::board_flow;
use super::request::TransitionRequest;

/// What a transition does to the card's autonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autonomy {
    Arm,
    Disarm,
}

/// The autonomy change and the consenting actor a commit records (`consentEffect`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentEffect {
    pub autonomy: Option<Autonomy>,
    pub consented_by: Option<String>,
}

/// Consent for a request. A card-move rule disarms without recording consent; a
/// working destination disarms unless a person moved it (then it arms).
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

/// Whether moving a card from `from` (on `from_board`) to `to` hands it to the board's
/// builder for the first time (`acceptsWork`).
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

/// The message a moved card's run starts with (`stageTransitionMessage`). `boards` is the
/// (source, destination) board pair of a cross-board move.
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
