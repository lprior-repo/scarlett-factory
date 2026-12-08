//! Wires phase-outcome moves into the board workflow's transition and run-state reducer.

use factory_board_engine::phase_outcome_move::{
    Binding, BoardEngine as OutcomeBoardEngine, BoardSource as OutcomeBoardSource,
    MoveRequest as OutcomeMoveRequest, MoveResult as OutcomeMoveResult, OutcomeDeps, OutcomeError,
    OutcomeStore, PullRequestDiscovery, ReviewLinks, apply_phase_outcome,
};
use factory_board_engine::store::DependencyError;
use mastra_contracts::factory_board_run::Actor;
use serde_json::Value;

use crate::Engine;
use crate::ports::{MoveIngress, MoveRequest, PhaseOutcomes, RunEnd};

/// Applies the ported phase-outcome rules using this workflow engine for outcome moves.
///
/// The store, board source, and review predicates remain host capabilities; requests themselves
/// pass through [`Engine::request_move`], so their run-state reduction follows the card move.
pub struct PhaseOutcomeAdapter<'a> {
    store: &'a dyn OutcomeStore,
    boards: &'a dyn OutcomeBoardSource,
    links: &'a dyn ReviewLinks,
    discover: Option<&'a dyn PullRequestDiscovery>,
}

impl<'a> PhaseOutcomeAdapter<'a> {
    pub fn new(
        store: &'a dyn OutcomeStore,
        boards: &'a dyn OutcomeBoardSource,
        links: &'a dyn ReviewLinks,
        discover: Option<&'a dyn PullRequestDiscovery>,
    ) -> Self {
        Self {
            store,
            boards,
            links,
            discover,
        }
    }
}

impl PhaseOutcomes for PhaseOutcomeAdapter<'_> {
    fn apply(
        &self,
        run_end: &RunEnd,
        board_engine: &dyn OutcomeBoardEngine,
    ) -> Result<bool, String> {
        let id = run_end
            .binding_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| "run-ended binding has no id".to_owned())?;
        let binding = Binding {
            id,
            org_id: &run_end.org_id,
            factory_project_id: &run_end.factory_project_id,
            work_item_id: &run_end.work_item_id,
            role: &run_end.role,
        };
        let deps = OutcomeDeps {
            store: self.store,
            boards: self.boards,
            engine: board_engine,
            links: self.links,
            discover: self.discover,
        };
        apply_phase_outcome(&deps, &binding).map_err(outcome_error_message)
    }
}

impl OutcomeBoardEngine for Engine<'_> {
    fn request_move(
        &self,
        request: &OutcomeMoveRequest<'_>,
    ) -> Result<OutcomeMoveResult, DependencyError> {
        let request = workflow_request(request);
        let result = Engine::request_move(self, &request).map_err(DependencyError::Failed)?;
        transition_result(&result)
    }
}

fn workflow_request(request: &OutcomeMoveRequest<'_>) -> MoveRequest {
    MoveRequest {
        org_id: request.org_id.to_owned(),
        factory_project_id: request.factory_project_id.to_owned(),
        work_item_id: request.work_item_id.to_owned(),
        board: request.board.to_owned(),
        stage: request.stage.to_owned(),
        expected_revision: request.expected_revision,
        actor: actor_of(request.actor.kind),
        actor_id: None,
        actor_binding_id: Some(request.actor.binding_id.to_owned()),
        actor_role: Some(request.actor.role.to_owned()),
        ingress: Some(MoveIngress {
            kind: request.ingress.kind.to_owned(),
            identity: request.ingress.identity.clone(),
        }),
        cause: Some(request.cause.clone()),
    }
}

fn actor_of(kind: &str) -> Actor {
    match kind {
        "human" => Actor::Human,
        "agent" => Actor::Agent,
        _ => Actor::Other,
    }
}

fn transition_result(result: &Value) -> Result<OutcomeMoveResult, DependencyError> {
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| DependencyError::Failed("transition result has no status".to_owned()))?;
    match status {
        "accepted" => Ok(OutcomeMoveResult::Accepted),
        "rejected" => Ok(OutcomeMoveResult::Rejected {
            code: required_text(result, "code")?,
            reason: required_text(result, "reason")?,
        }),
        _ => Err(DependencyError::Failed(format!(
            "transition result has unknown status {status:?}"
        ))),
    }
}

fn required_text(value: &Value, key: &str) -> Result<String, DependencyError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| DependencyError::Failed(format!("transition result has no {key}")))
}

fn outcome_error_message(error: OutcomeError) -> String {
    match error {
        OutcomeError::Rejected { message, .. } => message,
        OutcomeError::Dependency(DependencyError::Failed(message)) => message,
        OutcomeError::Dependency(DependencyError::Conflict) => {
            "work item update conflicted".to_owned()
        }
        OutcomeError::Malformed(message) => message.to_owned(),
    }
}
