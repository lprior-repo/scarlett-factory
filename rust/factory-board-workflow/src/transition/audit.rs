//! Audit logging for transition events (`rules/transition-service.js` `#recordTransition`).
//! Records stage moves and rejected transitions with actor, context, and metadata.

use crate::transition::actor::TransitionActor;
use serde::Serialize;
use std::collections::HashMap;

/// Extract audit actor info for the transition log.
pub fn audit_actor_of(actor: &TransitionActor) -> AuditActorInfo {
    let id = actor.id();
    let kind = match actor {
        TransitionActor::Human { .. } => {
            // JS: human actors with IDs like "agent:xxx" are treated as agents for audit
            if id.starts_with("agent:") || id == "factory-tool-result-rule" {
                "agent"
            } else if is_factory_principal_id(&id) {
                "system"
            } else {
                "human"
            }
        }
        TransitionActor::System { .. } => "system",
        TransitionActor::Agent { .. } => "agent",
        TransitionActor::Github { .. } | TransitionActor::Gitlab { .. } => "human",
    };
    AuditActorInfo {
        actor_id: id,
        actor_type: kind.to_owned(),
    }
}

/// Whether an ID is a Factory principal (`isFactoryPrincipalId`).
fn is_factory_principal_id(id: &str) -> bool {
    id.starts_with("factory:") || id.starts_with("tool:") || id.starts_with("automation:")
}

/// Serialized actor info for the audit log.
#[derive(Clone, Debug, Serialize)]
pub struct AuditActorInfo {
    pub actor_id: String,
    pub actor_type: String,
}

/// A target object referenced by a transition.
#[derive(Clone, Debug, Serialize)]
pub struct AuditTarget {
    pub r#type: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Payload for an audit log entry.
#[derive(Clone, Debug, Serialize)]
pub struct AuditEntry {
    pub org_id: String,
    pub factory_project_id: String,
    pub actor_id: String,
    pub actor_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub action: String,
    pub idempotency_key: String,
    pub targets: Vec<AuditTarget>,
    pub metadata: HashMap<String, String>,
}

/// Audit recorder that logs transition events.
pub trait AuditRecorder {
    fn record(&self, entry: AuditEntry);
}

/// Transition event passed to `on_transition_committed` callbacks.
pub struct TransitionCommittedEvent<'a> {
    pub transition_id: &'a str,
    pub board: &'a str,
    pub stage: &'a str,
    pub work_item_id: &'a str,
    pub revision: i32,
    pub from: &'a str,
}
