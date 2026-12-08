//! The move a transition request asks for, as the pure rules read it. Storage
//! fields (org, work item id, causal chain) are not part of these rules.

use serde_json::Value;

use super::actor::TransitionActor;

/// How the request arrived (`request.ingress`): its idempotency identity, the
/// transition id it asked for, and the ingress type (`human` or another).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingress {
    pub identity: String,
    pub transition_id: Option<String>,
    pub kind: String,
}

/// A transition request, reduced to the fields the decision rules read.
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
    /// The actor's profile as the request carries it (`actorProfile`), recorded on the audit entry.
    pub actor_profile: Option<Value>,
    /// The request's context (`context`), recorded on the audit entry when truthy.
    pub context: Option<Value>,
}

impl TransitionRequest {
    /// A person's move through the human ingress (`isHumanTransition`).
    pub fn is_human_transition(&self) -> bool {
        matches!(self.actor, TransitionActor::Human { .. }) && self.ingress.kind == "human"
    }

    /// Whether the request moves the card to a different board than it is on.
    pub fn moves_between_boards(&self) -> bool {
        self.to_board.as_deref().is_some_and(|to| to != self.board)
    }
}

/// The only stage of a single-stage card (`currentStage`).
pub fn current_stage(stages: &[String]) -> Option<&str> {
    match stages {
        [only] => Some(only.as_str()),
        _ => None,
    }
}

/// Whether an agent's stale move asked for the board and phase the card is already in
/// (`reachedTarget`). `current_board` is the card's board (`boardForWorkItem`).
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
