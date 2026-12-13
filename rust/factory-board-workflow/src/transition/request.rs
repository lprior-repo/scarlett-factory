use serde_json::Value;

use super::actor::TransitionActor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingress {
    pub identity: String,
    pub transition_id: Option<String>,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionRequest {
    pub board: String,
    pub to_board: Option<String>,
    pub stage: String,
    pub actor: TransitionActor,
    pub ingress: Ingress,
    pub event_route: bool,
    pub initial_entry: bool,
    pub reenter: bool,
    pub cause: Option<String>,
    pub expected_revision: u64,
    pub actor_profile: Option<Value>,
    pub context: Option<Value>,
}

impl TransitionRequest {
    pub fn is_human_transition(&self) -> bool {
        matches!(self.actor, TransitionActor::Human { .. }) && self.ingress.kind == "human"
    }

    pub fn moves_between_boards(&self) -> bool {
        self.to_board.as_deref().is_some_and(|to| to != self.board)
    }
}

pub fn current_stage(stages: &[String]) -> Option<&str> {
    match stages {
        [only] => Some(only.as_str()),
        _ => None,
    }
}

pub fn reached_target(
    request: &TransitionRequest,
    current_board: &str,
    current_stages: &[String],
) -> bool {
    if !matches!(request.actor, TransitionActor::Agent { .. })
        || request.event_route
        || request.initial_entry
        || request.reenter
        || request.moves_between_boards()
    {
        return false;
    }
    current_board == request.board && current_stage(current_stages) == Some(request.stage.as_str())
}
