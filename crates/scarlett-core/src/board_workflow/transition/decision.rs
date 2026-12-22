use super::actor::TransitionActor;
use super::request::TransitionRequest;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionKind {
    InvokeSkill { starts_after_own_move: bool },
    SendMessage { prepare_binding: bool },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDecision {
    pub kind: DecisionKind,
    pub role: Option<String>,
}

pub fn starts_run(decision: &RunDecision) -> bool {
    match decision.kind {
        DecisionKind::InvokeSkill { .. } => true,
        DecisionKind::SendMessage { prepare_binding } => prepare_binding,
        DecisionKind::Other => false,
    }
}

pub fn run_already_underway(request: &TransitionRequest, decision: &RunDecision) -> bool {
    if request.cause.as_deref() == Some("run_start") && !request.moves_between_boards() {
        return true;
    }
    if matches!(
        decision.kind,
        DecisionKind::InvokeSkill {
            starts_after_own_move: true
        }
    ) {
        return false;
    }
    match &request.actor {
        TransitionActor::Agent { role, .. } => Some(role.as_str()) == decision.role.as_deref(),
        _ => false,
    }
}
