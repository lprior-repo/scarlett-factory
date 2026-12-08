//! The transition service (`FactoryTransitionService` in `rules/transition-service.js`):
//! replays a stored answer, reconciles a stale move, decides the move and commits it.

use std::collections::HashMap;

use super::audit::{AuditEntry, AuditRecorder, AuditTarget, audit_actor_of};
use super::board::TransitionBoard;
use super::consent::{ConsentEffect, consent_effect};
use super::evaluation::Evaluation;
use super::pipeline::{self, BUSY_CARD_MOVE_REFUSAL, Refusal, Route, refuse};
use super::policy::TransitionPolicy;
use super::pr_rejection::{CardShape, pull_request_card_rejection};
use super::rejection::{
    CurrentPosition, Rejection, is_revision_conflict, rejection, stale_rejection,
};
use super::request::{TransitionRequest, reached_target};
use super::store::{CommitInput, TransitionResult, TransitionStore, WorkItem};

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
    /// Set by the board engine that stopped the card's run for this move (`markRunInterrupted`):
    /// a move within its board isn't refused as `card_busy`.
    pub run_interrupted: bool,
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

    /// Answers a transition request (`transition`).
    pub fn transition(&self, mut call: TransitionCall) -> TransitionResult {
        if let Some(stored) = self.store.result_by_ingress(&call.request.ingress.identity) {
            return stored;
        }
        let transition_id = call
            .request
            .ingress
            .transition_id
            .clone()
            .unwrap_or_else(|| (self.mint_id)());
        let item = self.store.get(&call.work_item_id);
        let request = &mut call.request;
        let (result, route) = if let Some(item) = &item {
            if request.is_human_transition() && !request.event_route && request.to_board.is_none() {
                let item_board = item.board_id();
                if request.board != item_board {
                    let original = std::mem::replace(&mut request.board, item_board.to_owned());
                    request.to_board = Some(original);
                }
            }
            match pipeline::route(&self.boards, &call, item) {
                Ok(route) => {
                    let result =
                        self.evaluate_and_commit(&call, &transition_id, item, &route, false);
                    (result, Some(route))
                }
                Err(refusal) => {
                    let result = self.refused(&call, &transition_id, refusal);
                    (result, None)
                }
            }
        } else {
            self.item_not_found(&call, &transition_id)
        };
        // Only record audit if not already recorded by refused() or evaluate_and_commit()
        // For item_not_found (Error variant), JS doesn't record audit because it throws
        if !matches!(&result, TransitionResult::Error { .. }) {
            self.record_transition(&call, &result, &transition_id, &item);
        }
        if !conflicts(&result) {
            return result;
        }
        self.handle_conflict(&call, &result, &transition_id, &item, route)
    }

    /// Resolves revision conflicts: reached target or stale.
    fn handle_conflict(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        transition_id: &str,
        item: &Option<WorkItem>,
        route: Option<Route<'_>>,
    ) -> TransitionResult {
        let Some(current) = self.store.get(&call.work_item_id) else {
            return result.clone();
        };
        let TransitionResult::Rejected(conflict) = result else {
            return result.clone();
        };
        if reached_target(&call.request, current.board_id(), &current.stages) {
            self.reach_target_retry(call, transition_id, &current, route, item, conflict)
        } else {
            stale(conflict, &current)
        }
    }

    /// JS throws TypeError for missing work item: model that.
    fn item_not_found(
        &self,
        call: &TransitionCall,
        transition_id: &str,
    ) -> (TransitionResult, Option<Route<'_>>) {
        let evaluation = Evaluation::Rejected {
            code: "invalid_transition".to_owned(),
            reason: "Work item not found.".to_owned(),
        };
        let commit_input = CommitInput {
            autonomy: None,
            consented_by: None,
            org_id: call.org_id.clone(),
            factory_project_id: call.factory_project_id.clone(),
            work_item_id: call.work_item_id.clone(),
            expected_revision: call.request.expected_revision,
            destination_stage: call.request.stage.clone(),
            destination_board: None,
            actor_id: audit_actor_of(&call.request.actor).actor_id,
            ingress_identity: call.request.ingress.identity.clone(),
            transition_id: transition_id.to_owned(),
            causal_chain: call.causal_chain.clone(),
            evaluation,
        };
        self.store.commit(commit_input);
        let result = TransitionResult::Error {
            name: "TypeError".to_owned(),
            message: "Cannot read properties of undefined (reading 'status')".to_owned(),
            code: None,
            transition_id: transition_id.to_owned(),
            item_id: call.work_item_id.to_owned(),
        };
        (result, None)
    }

    /// Reached target: retry commit with current revision.
    fn reach_target_retry(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        current: &WorkItem,
        route: Option<Route<'_>>,
        _item: &Option<WorkItem>,
        conflict: &Rejection,
    ) -> TransitionResult {
        let mut retry = call.clone();
        retry.request.expected_revision = current.revision;
        if let Some(route) = route {
            let again = self.evaluate_and_commit(&retry, transition_id, current, &route, true);
            let current_opt = Some(current.clone());
            self.record_transition(&retry, &again, transition_id, &current_opt);
            match again {
                TransitionResult::Rejected(again) if is_revision_conflict(&again) => {
                    match self.store.get(&call.work_item_id) {
                        Some(latest) => stale(&again, &latest),
                        None => TransitionResult::Error {
                            name: "TypeError".to_owned(),
                            message: "Cannot read properties of undefined (reading 'status')"
                                .to_owned(),
                            code: None,
                            transition_id: transition_id.to_owned(),
                            item_id: call.work_item_id.to_owned(),
                        },
                    }
                }
                other => other,
            }
        } else {
            stale(conflict, current)
        }
    }

    /// Routes and decides the move, then commits its evaluation (`#evaluateAndCommit`).
    fn evaluate_and_commit(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        item: &WorkItem,
        route: &Route<'_>,
        reached: bool,
    ) -> TransitionResult {
        let card_shape = item_card_shape(item);
        if let Some(reason) =
            pull_request_card_rejection(route.board, card_shape, &call.request.stage)
        {
            let refusal = refuse("invalid_transition", reason);
            return self.refused(call, transition_id, refusal);
        }
        if pipeline::busy_check_applies(call, route) && self.store.card_busy(&call.work_item_id) {
            let refusal = refuse("card_busy", BUSY_CARD_MOVE_REFUSAL);
            return self.refused(call, transition_id, refusal);
        }
        let request = &call.request;
        match pipeline::decide(call, transition_id, item, route) {
            Err(refusal) => self.refused(call, transition_id, refusal),
            Ok(accepted) => {
                let consent = if reached {
                    ConsentEffect {
                        autonomy: None,
                        consented_by: None,
                    }
                } else {
                    consent_effect(request, accepted.works, accepted.human_move)
                };
                let evaluation = Evaluation::Accepted {
                    accepted_intent: accepted.accepted_intent,
                    decisions: accepted.decisions,
                };
                let result = self.commit(call, transition_id, evaluation, consent);
                // JS throws TypeError for stale commits: Cannot read properties of undefined (reading 'status')
                if matches!(&result, TransitionResult::Rejected(r) if is_revision_conflict(r))
                    && !reached
                {
                    return TransitionResult::Error {
                        name: "TypeError".to_owned(),
                        message: "Cannot read properties of undefined (reading 'status')"
                            .to_owned(),
                        code: None,
                        transition_id: transition_id.to_owned(),
                        item_id: call.work_item_id.to_owned(),
                    };
                }
                result
            }
        }
    }

    /// Commits a refusal, which carries no consent.
    fn refused(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        refusal: Refusal,
    ) -> TransitionResult {
        let evaluation = Evaluation::Rejected {
            code: refusal.code,
            reason: refusal.reason,
        };
        let none = ConsentEffect {
            autonomy: None,
            consented_by: None,
        };
        self.commit(call, transition_id, evaluation, none)
    }

    /// Hands the evaluation to the store (`#commit`).
    fn commit(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        evaluation: Evaluation,
        consent: ConsentEffect,
    ) -> TransitionResult {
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
        self.store.commit(input).unwrap_or_else(|| {
            TransitionResult::Rejected(rejection(
                transition_id,
                &call.work_item_id,
                "invalid_transition",
                "Work item not found.",
            ))
        })
    }

    /// Constructs an audit entry for a transition.
    fn build_audit_entry(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        transition_id: &str,
        item: &Option<WorkItem>,
    ) -> AuditEntry {
        let actor_info = audit_actor_of(&call.request.actor);
        let action = match result {
            TransitionResult::Accepted { .. } => "factory.work_item.stage_moved".to_owned(),
            TransitionResult::Rejected(_) => "factory.work_item.transition_rejected".to_owned(),
            TransitionResult::Error { .. } => "factory.work_item.transition_rejected".to_owned(),
        };
        let metadata = self.transition_metadata(call, result, transition_id);
        let target_name = item
            .as_ref()
            .map(|i| i.title.clone())
            .filter(|t| !t.is_empty());
        let target = AuditTarget {
            r#type: "work_item".to_owned(),
            id: call.work_item_id.clone(),
            name: target_name,
        };
        AuditEntry {
            org_id: call.org_id.to_owned(),
            factory_project_id: call.factory_project_id.to_owned(),
            actor_id: actor_info.actor_id,
            actor_type: actor_info.actor_type,
            actor_profile: None,
            context: None,
            action,
            idempotency_key: transition_id.to_owned(),
            targets: vec![target],
            metadata,
        }
    }

    /// Builds transition metadata for audit entries.
    fn transition_metadata(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        transition_id: &str,
    ) -> HashMap<String, String> {
        let mut metadata = HashMap::new();
        metadata.insert("transitionId".to_owned(), transition_id.to_owned());
        metadata.insert("ingressType".to_owned(), call.request.ingress.kind.clone());
        if let Some(cause) = call.request.cause.as_deref() {
            metadata.insert("cause".to_owned(), cause.to_owned());
        }
        metadata.insert("configVersion".to_owned(), "1".to_owned());
        match result {
            TransitionResult::Accepted {
                stage, revision, ..
            } => {
                metadata.insert("to".to_owned(), stage.to_owned());
                metadata.insert("revision".to_owned(), revision.to_string());
            }
            TransitionResult::Rejected(rejection) => {
                metadata.insert("code".to_owned(), rejection.code.to_owned());
                metadata.insert("reason".to_owned(), rejection.reason.to_owned());
            }
            TransitionResult::Error { name, message, .. } => {
                metadata.insert("error".to_owned(), name.to_owned());
                metadata.insert("message".to_owned(), message.to_owned());
            }
        }
        metadata
    }

    /// JS skips audit when accepted move doesn't actually move the card.
    fn no_move_for_record(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        item: &Option<WorkItem>,
    ) -> bool {
        if let (TransitionResult::Accepted { stage, .. }, Some(item)) = (result, item) {
            let from = item.stages.last().map(|s| s.as_str()).unwrap_or("");
            let moved_boards = call
                .request
                .to_board
                .as_deref()
                .is_some_and(|b| b != call.request.board);
            return stage == from && !call.request.reenter && !moved_boards;
        }
        false
    }

    /// Records the transition in the audit log (`#recordTransition`).
    fn record_transition(
        &self,
        call: &TransitionCall,
        result: &TransitionResult,
        transition_id: &str,
        item: &Option<WorkItem>,
    ) {
        let Some(audit) = self.audit else { return };
        if self.no_move_for_record(call, result, item) {
            return;
        }
        let entry = self.build_audit_entry(call, result, transition_id, item);
        audit.record(entry);
    }
}

/// Whether a result is the commit losing the card's revision race.
fn conflicts(result: &TransitionResult) -> bool {
    matches!(result, TransitionResult::Rejected(r) if is_revision_conflict(r))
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

/// Derive the card's pull request shape from its source (`hasPullRequest`).
fn item_card_shape(item: &WorkItem) -> CardShape {
    let is_pr = item
        .external_source
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .map(|k| k == "pullRequest")
        .unwrap_or(false);
    let has_pr = is_pr;
    CardShape {
        standalone_pull_request: is_pr,
        has_pull_request: has_pr,
    }
}
