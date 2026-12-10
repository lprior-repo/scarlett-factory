//! Shaping of one rule transition in `DispatcherEngine#applyTransition` (`dist/rules/dispatcher.js`):
//! the verdict that refuses it, and the request the board engine's `requestMove` receives. The move
//! and its persisted rows stay with the board engine; the target assertion stays with the caller.
//! This module decides only what the shipped method sends.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::decision_route::ChainLink;
use crate::event_routing::untrusted_pull_request_event;

/// The actor the dispatcher acts as when the decision carries no approval (`factory-rule-dispatcher`).
pub const DISPATCHER_ACTOR_ID: &str = "factory-rule-dispatcher";

/// The `cause` every rule transition records.
pub const RULE_DECISION_CAUSE: &str = "rule_decision";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Actor {
    Human {
        id: String,
    },
    System {
        id: String,
    },
    /// `{type: "github", login, trusted, factoryAuthored}` (the record's GitHub actor).
    Github {
        login: String,
        trusted: bool,
        #[serde(rename = "factoryAuthored")]
        factory_authored: bool,
    },
    /// `{type: "gitlab", username, trusted, factoryAuthored}` (the record's GitLab actor).
    Gitlab {
        username: String,
        trusted: bool,
        #[serde(rename = "factoryAuthored")]
        factory_authored: bool,
    },
}

impl Actor {
    /// `{type: "human", id: approvedBy}` when the record carries a non-empty approver, else the
    /// dispatcher as system (`record.approvedBy ? … : …`).
    pub fn for_transition(approved_by: Option<&str>) -> Actor {
        match approved_by.filter(|id| !id.is_empty()) {
            Some(id) => Actor::Human { id: id.to_owned() },
            None => Actor::System {
                id: DISPATCHER_ACTOR_ID.to_owned(),
            },
        }
    }
}

/// `deferredActor(record)`: the record's GitHub or GitLab actor when it carries the fields the
/// shipped check requires, else the dispatcher as system.
pub fn deferred_actor(record_actor: Option<&Value>) -> Actor {
    match record_actor.and_then(|actor| Actor::deserialize(actor).ok()) {
        Some(actor @ (Actor::Github { .. } | Actor::Gitlab { .. })) => actor,
        _ => Actor::System {
            id: DISPATCHER_ACTOR_ID.to_owned(),
        },
    }
}

/// A refusal `FactoryRuleRejectedError` carries: `retryable` is `code !== "stale"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRejection {
    pub code: Option<String>,
    pub reason: String,
    pub retryable: bool,
}

/// A verdict the dispatcher reads: an earlier attempt's stored result, or the board engine's answer
/// to the move. An absent or accepted stored result proceeds to `requestMove`, which answers replays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict<'a> {
    Accepted,
    Rejected {
        code: Option<&'a str>,
        reason: &'a str,
    },
}

/// The refusal a rejected verdict throws (`throw new FactoryRuleRejectedError(code, reason, code !== "stale")`).
pub fn refusal(verdict: Verdict<'_>) -> Option<RuleRejection> {
    match verdict {
        Verdict::Accepted => None,
        Verdict::Rejected { code, reason } => Some(RuleRejection {
            code: code.map(str::to_owned),
            reason: reason.to_owned(),
            retryable: code != Some("stale"),
        }),
    }
}

/// The event that makes a move untrusted (`decision.event && untrustedPullRequestEvent(decision.event)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventFacts<'a> {
    pub kind: &'a str,
    pub actor_trusted: Option<bool>,
}

/// The decision and card fields `#applyTransition` reads.
#[derive(Debug, Clone, Copy)]
pub struct TransitionInput<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub idempotency_key: &'a str,
    pub approved_by: Option<&'a str>,
    pub work_item_id: &'a str,
    pub item_revision: u64,
    pub board: &'a str,
    pub stage: &'a str,
    pub reenter: bool,
    pub event: Option<EventFacts<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ingress {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub identity: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The argument of `boardEngine.requestMove` for a rule transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub board: String,
    pub stage: String,
    pub expected_revision: u64,
    pub actor: Actor,
    pub ingress: Ingress,
    pub cause: &'static str,
    pub causal_chain: Vec<ChainLink>,
    #[serde(skip_serializing_if = "is_false")]
    pub reenter: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub untrusted_pull_request_event: bool,
    /// `initialEntry`: the card is entering its board's initial phase (`createWorkItem`, materialised cards).
    #[serde(skip_serializing_if = "is_false")]
    pub initial_entry: bool,
    /// `routeFiling`: the move files a card an intake route placed; its move past the edges is allowed.
    #[serde(skip_serializing_if = "is_false")]
    pub route_filing: bool,
}

/// Builds `requestMove`'s argument from the decision and the extended chain `executeDecision` made.
pub fn move_request(input: &TransitionInput<'_>, next_chain: &[ChainLink]) -> MoveRequest {
    let untrusted = input
        .event
        .is_some_and(|event| untrusted_pull_request_event(event.kind, event.actor_trusted));
    MoveRequest {
        org_id: input.org_id.to_owned(),
        factory_project_id: input.factory_project_id.to_owned(),
        work_item_id: input.work_item_id.to_owned(),
        board: input.board.to_owned(),
        stage: input.stage.to_owned(),
        expected_revision: input.item_revision,
        actor: Actor::for_transition(input.approved_by),
        ingress: Ingress {
            kind: "rule",
            identity: format!("decision:{}", input.idempotency_key),
        },
        cause: RULE_DECISION_CAUSE,
        causal_chain: next_chain.to_vec(),
        reenter: input.reenter,
        untrusted_pull_request_event: untrusted,
        initial_entry: false,
        route_filing: false,
    }
}

#[cfg(test)]
mod actor_tests {
    use serde_json::json;

    use super::{Actor, DISPATCHER_ACTOR_ID, deferred_actor};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn github_actor_serializes_in_the_shipped_field_order() -> TestResult {
        let actor = Actor::Github {
            login: "octocat".to_owned(),
            trusted: true,
            factory_authored: false,
        };
        assert_eq!(
            serde_json::to_string(&actor)?,
            r#"{"type":"github","login":"octocat","trusted":true,"factoryAuthored":false}"#
        );
        Ok(())
    }

    #[test]
    fn gitlab_actor_serializes_in_the_shipped_field_order() -> TestResult {
        let actor = Actor::Gitlab {
            username: "maintainer".to_owned(),
            trusted: false,
            factory_authored: true,
        };
        assert_eq!(
            serde_json::to_string(&actor)?,
            r#"{"type":"gitlab","username":"maintainer","trusted":false,"factoryAuthored":true}"#
        );
        Ok(())
    }

    #[test]
    fn deferred_actor_keeps_a_complete_forge_actor_and_otherwise_acts_as_the_dispatcher()
    -> TestResult {
        let system = Actor::System {
            id: DISPATCHER_ACTOR_ID.to_owned(),
        };
        let gitlab = json!({"type": "gitlab", "username": "maintainer", "trusted": true, "factoryAuthored": false});
        assert_eq!(
            deferred_actor(Some(&gitlab)),
            Actor::Gitlab {
                username: "maintainer".to_owned(),
                trusted: true,
                factory_authored: false,
            }
        );
        let partial = json!({"type": "github", "login": "octocat", "trusted": true});
        assert_eq!(deferred_actor(Some(&partial)), system);
        let human = json!({"type": "human", "id": "alice"});
        assert_eq!(deferred_actor(Some(&human)), system);
        assert_eq!(deferred_actor(None), system);
        Ok(())
    }
}
