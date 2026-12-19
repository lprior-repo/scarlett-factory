use serde_json::{Map, Value, json};

use super::audit::{AuditEntry, AuditRecorder, AuditTarget, audit_actor_of};
use super::board::TransitionBoard;
use super::consent::{ConsentEffect, consent_effect};
use super::evaluation::Evaluation;
use super::pipeline::{self, BUSY_CARD_MOVE_REFUSAL, Refusal, refuse};
use super::policy::TransitionPolicy;
use super::pr_rejection::CardShape;
use super::rejection::{
    CurrentPosition, Rejection, is_revision_conflict, rejection, stale_rejection,
};
use super::request::{TransitionRequest, reached_target};
use super::store::{
    BUSY_DEFERRED_STATUSES, BusyQuery, CommitInput, CommitOutcome, TransitionResult,
    TransitionStore, WorkItem,
};

const ITEM_NOT_FOUND: &str = "Work item not found.";

pub struct InstalledBoard {
    pub board: TransitionBoard,
    pub policy: Option<Box<dyn TransitionPolicy>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransitionCall {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub request: TransitionRequest,
    pub causal_chain: Vec<Value>,
    pub plan_approved: bool,
    pub plans_auto_approved: bool,
    pub completed_tool: Option<String>,
    pub run_interrupted: bool,
    pub route_filing: bool,
    pub untrusted_pull_request_event: bool,
}

pub struct TransitionService<'s> {
    boards: Vec<InstalledBoard>,
    store: &'s dyn TransitionStore,
    mint_id: &'s dyn Fn() -> String,
    audit: Option<&'s dyn AuditRecorder>,
    config_version: Option<String>,
}

impl<'s> TransitionService<'s> {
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
            config_version: None,
        }
    }

    pub fn with_audit(&mut self, audit: &'s dyn AuditRecorder) -> &mut Self {
        self.audit = Some(audit);
        self
    }

    pub fn with_config_version(&mut self, version: String) -> &mut Self {
        self.config_version = Some(version);
        self
    }

    pub fn transition(&self, mut call: TransitionCall) -> TransitionResult {
        let identity = call.request.ingress.identity.clone();
        if let Some(stored) =
            self.store
                .result_by_ingress(&call.org_id, &call.factory_project_id, &identity)
        {
            return stored;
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
            );
            self.record_transition(&call, &result, &transition_id, None);
            return result;
        };
        adopt_card_board(&mut call.request, &item);
        let mut from = item;
        let mut result = self.decide_and_commit(&call, &transition_id, &from, false);
        let conflict = conflict_of(&result).cloned();
        if let Some(conflict) = conflict {
            match self.store.get(&call.org_id, &call.work_item_id) {
                Some(current)
                    if reached_target(&call.request, current.board_id(), &current.stages) =>
                {
                    call.request.expected_revision = current.revision;
                    result = self.decide_and_commit(&call, &transition_id, &current, true);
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
        result
    }

    fn decide_and_commit(
        &self,
        call: &TransitionCall,
        transition_id: &str,
        item: &WorkItem,
        reached: bool,
    ) -> TransitionResult {
        let route = match pipeline::route(&self.boards, call, item) {
            Ok(route) => route,
            Err(refusal) => return self.refused(call, transition_id, refusal),
        };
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
        self.commit(call, transition_id, evaluation, no_consent())
    }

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
        match self.store.commit(input) {
            CommitOutcome::Committed(result) => result,
            CommitOutcome::Missing => TransitionResult::Rejected(rejection(
                transition_id,
                &call.work_item_id,
                "invalid_transition",
                ITEM_NOT_FOUND,
            )),
        }
    }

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
            actor_profile: call.request.actor_profile.clone(),
            context: call.request.context.clone().filter(is_truthy),
            action: action.to_owned(),
            idempotency_key: transition_id.to_owned(),
            targets: vec![AuditTarget {
                r#type: "work_item".to_owned(),
                id: call.work_item_id.clone(),
                name: item.map(|i| i.title.clone()),
            }],
            metadata: transition_metadata(
                call,
                result,
                transition_id,
                item,
                self.config_version.as_deref(),
            ),
        }
    }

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

fn no_consent() -> ConsentEffect {
    ConsentEffect {
        autonomy: None,
        consented_by: None,
    }
}

fn single_stage(stages: &[String]) -> Option<&str> {
    match stages {
        [only] => Some(only.as_str()),
        _ => None,
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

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

fn transition_metadata(
    call: &TransitionCall,
    result: &TransitionResult,
    transition_id: &str,
    item: Option<&WorkItem>,
    config_version: Option<&str>,
) -> Map<String, Value> {
    let request = &call.request;
    let mut metadata = Map::new();
    metadata.insert("transitionId".to_owned(), json!(transition_id));
    metadata.insert("ingressType".to_owned(), json!(request.ingress.kind));
    metadata.insert("cause".to_owned(), json!(request.cause));
    if let Some(version) = config_version {
        metadata.insert("configVersion".to_owned(), json!(version));
    }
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

fn conflict_of(result: &TransitionResult) -> Option<&Rejection> {
    match result {
        TransitionResult::Rejected(r) if is_revision_conflict(r) => Some(r),
        _ => None,
    }
}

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

pub(super) fn item_card_shape(item: &WorkItem) -> CardShape {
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
