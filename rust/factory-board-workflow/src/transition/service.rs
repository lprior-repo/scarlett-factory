//! The transition service (`FactoryTransitionService` in `rules/transition-service.js`):
//! replays a stored answer, reconciles a stale move, decides the move and commits it.

use serde_json::{Map, Value, json};

use super::audit::{AuditEntry, AuditRecorder, AuditTarget, audit_actor_of};
use super::board::TransitionBoard;
use super::consent::{ConsentEffect, consent_effect};
use super::evaluation::Evaluation;
use super::pipeline::{self, BUSY_CARD_MOVE_REFUSAL, Refusal, refuse};
use super::policy::TransitionPolicy;
use super::pr_rejection::{CardShape, pull_request_card_rejection};
use super::rejection::{
    CurrentPosition, Rejection, is_revision_conflict, rejection, stale_rejection,
};
use super::request::{TransitionRequest, reached_target};
use super::store::{
    BUSY_DEFERRED_STATUSES, BusyQuery, CommitInput, CommitOutcome, TransitionResult,
    TransitionStore, WorkItem,
};

/// The message of the TypeError JS throws when a commit answers `stale`: the stale commit has
/// no `result`, and `#commit` reads `result.status` from it.
const STALE_COMMIT_READ_ERROR: &str = "Cannot read properties of undefined (reading 'status')";

/// An exception the JS transition service throws instead of answering a move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionError {
    pub name: String,
    pub message: String,
}

/// The rejection reason for a move whose work item the store does not hold.
const ITEM_NOT_FOUND: &str = "Work item not found.";

/// A board the service routes moves over, with the policy its phases answer to.
pub struct InstalledBoard {
    pub board: TransitionBoard,
    pub policy: Option<Box<dyn TransitionPolicy>>,
}

/// One transition request as the service receives it: the move, its storage scope, and the
/// facts the rules read beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionCall {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub request: TransitionRequest,
    pub causal_chain: Vec<String>,
    pub plan_approved: bool,
    pub plans_auto_approved: bool,
    pub completed_tool: Option<String>,
    pub run_interrupted: bool,
    /// The move files the card past its board's edges (`routeFiling`).
    pub route_filing: bool,
    /// The move came from an untrusted pull request event (`untrustedPullRequestEvent`).
    pub untrusted_pull_request_event: bool,
}

/// The transition service over the installed boards and a store.
pub struct TransitionService<'s> {
    boards: Vec<InstalledBoard>,
    store: &'s dyn TransitionStore,
    mint_id: &'s dyn Fn() -> String,
    audit: Option<&'s dyn AuditRecorder>,
}

impl<'s> TransitionService<'s> {
    /// A service over `boards`, committing through `store`; `mint_id` names a transition the
    /// ingress did not.
    pub fn new(
        boards: Vec<InstalledBoard>,
        store: &'s dyn TransitionStore,
        mint_id: &'s dyn Fn() -> String,
    ) -> Self {
        Self {
            boards,
            store,
            mint_id,
            audit: None,
        }
    }

    /// Sets an optional audit recorder.
    pub fn with_audit(&mut self, audit: &'s dyn AuditRecorder) -> &mut Self {
        self.audit = Some(audit);
        self
    }

    /// Answers a transition request (`transition`). Records the transition exactly once. An `Err`
    /// is the exception JS throws instead of answering; nothing is recorded for it.
    pub fn transition(
        &self,
        mut call: TransitionCall,
    ) -> Result<TransitionResult, TransitionError> {
        let identity = call.request.ingress.identity.clone();
        if let Some(stored) =
            self.store
                .result_by_ingress(&call.org_id, &call.factory_project_id, &identity)
        {
            return Ok(stored);
        }
        let transition_id = call
            .request
            .ingress
            .transition_id
            .clone()
            .unwrap_or_else(|| (self.mint_id)());
        let Some(item) = self.store.get(&call.org_id, &call.work_item_id) else {
            let result = self.refused(
                &call,
                &transition_id,
                refuse("invalid_transition", ITEM_NOT_FOUND),
            )?;
            self.record_transition(&call, &result, &transition_id, None);
            return Ok(result);
        };
        adopt_card_board(&mut call.request, &item);
        let mut from = item;
        let mut result = self.decide_and_commit(&call, &transition_id, &from, false)?;
        let conflict = conflict_of(&result).cloned();
        if let Some(conflict) = conflict {
            match self.store.get(&call.org_id, &call.work_item_id) {
                Some(current)
                    if reached_target(&call.request, current.board_id(), &current.stages) =>
                {
                    call.request.expected_revision = current.revision;
                    result = self.decide_and_commit(&call, &transition_id, &current, true)?;
                    from = current;
                    if let Some(again) = conflict_of(&result).cloned() {
                        result = self
                            .store
                            .get(&call.org_id, &call.work_item_id)
                            .map_or(result, |latest| stale(&again, &latest));
                    }
                }
                Some(current) => result = stale(&conflict, &current),
                None => {}
            }
        }
        self.record_transition(&call, &result, &transition_id, Some(&from));
        Ok(result)
    }

    /// Routes and decides the move, then commits it (`#evaluateAndCommit`).
    fn decide_and_commit(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        item: &WorkItem,
        reached: bool,
    ) -> Result<TransitionResult, TransitionError> {
        let route = match pipeline::route(&self.boards, call, item) {
            Ok(route) => route,
            Err(refusal) => return self.refused(call, transition_id, refusal),
        };
        if let Some(reason) =
            pull_request_card_rejection(route.board, item_card_shape(item), &call.request.stage)
        {
            return self.refused(call, transition_id, refuse("invalid_transition", reason));
        }
        let busy = BusyQuery {
            org_id: &call.org_id,
            factory_project_id: &call.factory_project_id,
            statuses: &BUSY_DEFERRED_STATUSES,
            work_item_id: &call.work_item_id,
        };
        if pipeline::busy_check_applies(call, &route) && self.store.card_busy(&busy) {
            return self.refused(
                call,
                transition_id,
                refuse("card_busy", BUSY_CARD_MOVE_REFUSAL),
            );
        }
        let accepted = match pipeline::decide(call, transition_id, item, &route) {
            Ok(accepted) => accepted,
            Err(refusal) => return self.refused(call, transition_id, refusal),
        };
        let consent = if reached {
            no_consent()
        } else {
            consent_effect(&call.request, accepted.works, accepted.human_move)
        };
        let evaluation = Evaluation::Accepted {
            accepted_intent: accepted.accepted_intent,
            decisions: accepted.decisions,
        };
        self.commit(call, transition_id, evaluation, consent)
    }

    /// Commits a refusal, which carries no consent.
    fn refused(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        refusal: Refusal,
    ) -> Result<TransitionResult, TransitionError> {
        let evaluation = Evaluation::Rejected {
            code: refusal.code,
            reason: refusal.reason,
        };
        self.commit(call, transition_id, evaluation, no_consent())
    }

    /// Hands the evaluation to the store (`#commit`). A missing work item is the
    /// `invalid_transition` rejection JS returns. A stale commit carries no result, and JS reads
    /// `result.status` from it, so it throws that read's TypeError.
    fn commit(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        evaluation: Evaluation,
        consent: ConsentEffect,
    ) -> Result<TransitionResult, TransitionError> {
        let request = &call.request;
        let destination_board = if request.moves_between_boards() {
            request.to_board.clone()
        } else {
            None
        };
        let input = CommitInput {
            autonomy: consent.autonomy,
            consented_by: consent.consented_by,
            org_id: call.org_id.clone(),
            factory_project_id: call.factory_project_id.clone(),
            work_item_id: call.work_item_id.clone(),
            expected_revision: request.expected_revision,
            destination_stage: request.stage.clone(),
            destination_board,
            actor_id: request.actor.id(),
            ingress_identity: request.ingress.identity.clone(),
            transition_id: transition_id.to_owned(),
            causal_chain: call.causal_chain.clone(),
            evaluation,
        };
        match self.store.commit(input) {
            CommitOutcome::Committed(result) => Ok(result),
            CommitOutcome::Missing => Ok(TransitionResult::Rejected(rejection(
                transition_id,
                &call.work_item_id,
                "invalid_transition",
                ITEM_NOT_FOUND,
            ))),
            CommitOutcome::Stale => Err(TransitionError {
                name: "TypeError".to_owned(),
                message: STALE_COMMIT_READ_ERROR.to_owned(),
            }),
        }
    }

    /// Constructs an audit entry for a transition.
    fn build_audit_entry(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        transition_id: &str,
        item: Option<&WorkItem>,
    ) -> AuditEntry {
        let actor_info = audit_actor_of(&call.request.actor);
        let action = match result {
            TransitionResult::Accepted { .. } => "factory.work_item.stage_moved",
            TransitionResult::Rejected(_) => "factory.work_item.transition_rejected",
        };
        AuditEntry {
            org_id: call.org_id.to_owned(),
            factory_project_id: call.factory_project_id.to_owned(),
            actor_id: actor_info.actor_id,
            actor_type: actor_info.actor_type,
            actor_profile: None,
            context: None,
            action: action.to_owned(),
            idempotency_key: transition_id.to_owned(),
            targets: vec![AuditTarget {
                r#type: "work_item".to_owned(),
                id: call.work_item_id.clone(),
                name: item.map(|i| i.title.clone()),
            }],
            metadata: transition_metadata(call, result, transition_id, item),
        }
    }

    /// JS skips audit when an accepted move doesn't actually move the card.
    fn no_move_for_record(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        item: Option<&WorkItem>,
    ) -> bool {
        match (result, item) {
            (TransitionResult::Accepted { stage, .. }, Some(item)) => {
                single_stage(&item.stages) == Some(stage.as_str())
                    && !call.request.reenter
                    && !call.request.moves_between_boards()
            }
            _ => false,
        }
    }

    /// Records the transition in the audit log (`#recordTransition`).
    fn record_transition(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        transition_id: &str,
        item: Option<&WorkItem>,
    ) {
        let Some(audit) = self.audit else { return };
        if self.no_move_for_record(call, result, item) {
            return;
        }
        audit.record(self.build_audit_entry(call, result, transition_id, item));
    }
}

/// The consent of a move that files nothing new: a refusal, or a reached-target retry.
fn no_consent() -> ConsentEffect {
    ConsentEffect {
        autonomy: None,
        consented_by: None,
    }
}

/// The card's stage when it has exactly one stage (JS `item.stages.length === 1`).
fn single_stage(stages: &[String]) -> Option<&str> {
    match stages {
        [only] => Some(only.as_str()),
        _ => None,
    }
}

/// Moves a human's card-board request onto the card's own board (`isHumanTransition` branch of
/// `transition`): the request asked for the board it was on, the card lives on another.
fn adopt_card_board(request: &mut TransitionRequest, item: &WorkItem) {
    if !(request.is_human_transition() && !request.event_route && request.to_board.is_none()) {
        return;
    }
    let item_board = item.board_id();
    if request.board != item_board {
        let original = std::mem::replace(&mut request.board, item_board.to_owned());
        request.to_board = Some(original);
    }
}

/// The audit metadata of a transition (`#recordTransition`), with the JS value types.
fn transition_metadata(
    call: &TransitionCall,
    result: &TransitionResult,
    transition_id: &str,
    item: Option<&WorkItem>,
) -> Map<String, Value> {
    let request = &call.request;
    let mut metadata = Map::new();
    metadata.insert("transitionId".to_owned(), json!(transition_id));
    metadata.insert("ingressType".to_owned(), json!(request.ingress.kind));
    metadata.insert("cause".to_owned(), json!(request.cause));
    metadata.insert("configVersion".to_owned(), json!("1"));
    if let Some(from) = item.and_then(|i| single_stage(&i.stages)) {
        metadata.insert("from".to_owned(), json!(from));
    }
    if request.moves_between_boards() {
        metadata.insert("fromBoard".to_owned(), json!(request.board));
        if let Some(to_board) = &request.to_board {
            metadata.insert("toBoard".to_owned(), json!(to_board));
        }
    }
    if request.reenter {
        metadata.insert("reenter".to_owned(), json!(true));
    }
    match result {
        TransitionResult::Accepted {
            stage, revision, ..
        } => {
            metadata.insert("to".to_owned(), json!(stage));
            metadata.insert("revision".to_owned(), json!(revision));
        }
        TransitionResult::Rejected(rejection) => {
            metadata.insert("to".to_owned(), json!(request.stage));
            metadata.insert("code".to_owned(), json!(rejection.code));
            metadata.insert("reason".to_owned(), json!(rejection.reason));
        }
    }
    metadata
}

/// The rejection of a commit that lost the card's revision race, if this is one.
fn conflict_of(result: &TransitionResult) -> Option<&Rejection> {
    match result {
        TransitionResult::Rejected(r) if is_revision_conflict(r) => Some(r),
        _ => None,
    }
}

/// The stale rejection that names where the card is now (`staleRejection`).
fn stale(result: &Rejection, current: &WorkItem) -> TransitionResult {
    let position = CurrentPosition {
        revision: current.revision,
        stages: &current.stages,
    };
    TransitionResult::Rejected(stale_rejection(
        &result.transition_id,
        &result.item_id,
        &position,
    ))
}

/// The card's pull request shape (`hasPullRequest`, `isPullRequestCard`, `pullRequestSources`).
fn item_card_shape(item: &WorkItem) -> CardShape {
    let source = &item.external_source;
    let is_pr = matches!(
        source
            .get("integrationId")
            .and_then(serde_json::Value::as_str),
        Some("github" | "gitlab")
    ) && source.get("type").and_then(serde_json::Value::as_str) == Some("pull-request");
    let attached = item
        .work_item
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|sources| {
            sources.iter().any(|s| {
                s.get("sourceType").and_then(serde_json::Value::as_str) == Some("pull-request")
            })
        });
    CardShape {
        standalone_pull_request: is_pr,
        has_pull_request: is_pr || attached,
    }
}
