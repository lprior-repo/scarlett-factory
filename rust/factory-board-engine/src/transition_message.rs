//! The follow-up message `#applyTransition` queues after a rule move lands (`decision.message`).
//! The commit's ingress is keyed to the revision the move produced, so a replay queues once. This
//! module decides the commit's arguments and how its outcome is read; the storage write stays with
//! the caller.

use serde::Serialize;

use crate::decision_route::ChainLink;
use crate::event_routing::untrusted_pull_request_event;
use crate::transition_apply::{Actor, DISPATCHER_ACTOR_ID, EventFacts};

pub const QUEUE_STALE: &str =
    "Factory transition message was not queued: the work item changed concurrently.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IdleBehavior {
    Wake,
    Persist,
}

/// The `sendMessage` decision the commit carries.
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

/// The arguments of `storage.commitRuleEvaluation` for the transition message (`now` aside).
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

/// The message a decision carries; `role` is set only when the decision names one.
#[derive(Debug, Clone, Copy)]
pub struct TransitionText<'a> {
    pub text: &'a str,
    pub role: Option<&'a str>,
}

/// The scope and facts of one transition's message commit.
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

/// The commit for the message, or `None` when the decision has none.
/// The record's actor stands in the dispatcher when the record has none.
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
        actor: scope
            .record_actor
            .cloned()
            .unwrap_or_else(|| Actor::System {
                id: DISPATCHER_ACTOR_ID.to_owned(),
            }),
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

/// How the commit's result is read: `Missing` returns quietly; `Stale` and any non-accepted status throw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueOutcome<'a> {
    Missing,
    Stale,
    Result { status: Option<&'a str> },
}

/// The error the dispatcher throws for a queue outcome, or `None` when the message is queued.
pub fn queue_error(outcome: QueueOutcome<'_>) -> Option<String> {
    match outcome {
        QueueOutcome::Missing => None,
        QueueOutcome::Stale => Some(QUEUE_STALE.to_owned()),
        QueueOutcome::Result {
            status: Some("accepted"),
        } => None,
        QueueOutcome::Result { status } => Some(format!(
            "Factory transition message was not queued: {}.",
            status.unwrap_or("unknown")
        )),
    }
}
