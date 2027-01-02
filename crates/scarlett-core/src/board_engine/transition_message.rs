use serde::Serialize;

use crate::board_engine::decision_route::ChainLink;
use crate::board_engine::event_routing::untrusted_pull_request_event;
use crate::board_engine::transition_apply::{Actor, DISPATCHER_ACTOR_ID, EventFacts};

pub const QUEUE_STALE: &str =
    "Factory transition message was not queued: the work item changed concurrently.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IdleBehavior {
    Wake,
    Persist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendMessage {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub idempotency_key: String,
    pub message: String,
    pub priority: &'static str,
    pub idle_behavior: IdleBehavior,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageIngress {
    pub identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageOutcome {
    pub status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageCommit {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub ingress: MessageIngress,
    pub expected_revision: u64,
    pub actor: Actor,
    pub outcome: MessageOutcome,
    pub decisions: Vec<SendMessage>,
    pub causal_chain: Vec<ChainLink>,
}

#[derive(Debug, Clone, Copy)]
pub struct TransitionText<'a> {
    pub text: &'a str,
    pub role: Option<&'a str>,
}

#[derive(Debug, Clone, Copy)]
pub struct MessageScope<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub idempotency_key: &'a str,
    pub moved_revision: u64,
    pub record_actor: Option<&'a Actor>,
    pub event: Option<EventFacts<'a>>,
}

pub fn message_commit(
    scope: &MessageScope<'_>,
    message: Option<TransitionText<'_>>,
    next_chain: &[ChainLink],
) -> Option<MessageCommit> {
    let message = message?;
    let key = format!("{}:message", scope.idempotency_key);
    let untrusted = scope
        .event
        .is_some_and(|event| untrusted_pull_request_event(event.kind, event.actor_trusted));
    Some(MessageCommit {
        org_id: scope.org_id.to_owned(),
        factory_project_id: scope.factory_project_id.to_owned(),
        work_item_id: scope.work_item_id.to_owned(),
        ingress: MessageIngress {
            identity: format!("decision:{key}@{}", scope.moved_revision),
        },
        expected_revision: scope.moved_revision,
        actor: match scope.record_actor.clone() {
            Some(actor) => actor,
            None => Actor::System {
                id: DISPATCHER_ACTOR_ID.to_owned(),
            },
        },
        outcome: MessageOutcome { status: "accepted" },
        decisions: vec![SendMessage {
            kind: "sendMessage",
            idempotency_key: key,
            message: message.text.to_owned(),
            priority: "high",
            idle_behavior: if untrusted {
                IdleBehavior::Persist
            } else {
                IdleBehavior::Wake
            },
            role: message.role.map(str::to_owned),
        }],
        causal_chain: next_chain.to_vec(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueOutcome<'a> {
    Missing,
    Stale,
    Result { status: Option<&'a str> },
}

pub fn queue_error(outcome: QueueOutcome<'_>) -> Option<String> {
    match outcome {
        QueueOutcome::Missing => None,
        QueueOutcome::Stale => Some(QUEUE_STALE.to_owned()),
        QueueOutcome::Result {
            status: Some("accepted"),
        } => None,
        QueueOutcome::Result { status } => Some(format!(
            "Factory transition message was not queued: {}.",
            match status {
                Some(status) => status,
                None => "unknown",
            }
        )),
    }
}
