//! `factoryRequestContext` (dispatcher.js:258-282) as the JSON document the request context carries.
//! The JS `getState`/`getWorkspace` functions are live accessors, so the host passes their values.

use serde_json::{Value, json};

/// The live session fields `factoryRequestContext` reads.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextInput<'a> {
    pub user_id: &'a str,
    pub org_id: &'a str,
    pub session_id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub state: Value,
    /// `session.identity.getId()`.
    pub identity_id: &'a str,
    /// `session.identity.getOwnerId()`.
    pub owner_id: &'a str,
    /// `session.model.get() ?? ""`.
    pub model_id: Option<&'a str>,
    pub workspace: Value,
}

/// The `requestContext` the dispatcher sets: `user` and `controller`.
pub fn factory_request_context(input: &ContextInput<'_>) -> Value {
    json!({
        "user": {
            "workosId": input.user_id,
            "organizationId": input.org_id,
        },
        "controller": {
            "state": input.state,
            "sessionId": input.session_id,
            "threadId": input.thread_id,
            "resourceId": input.resource_id,
            "session": {
                "id": input.identity_id,
                "ownerId": input.owner_id,
                "modelId": input.model_id.unwrap_or(""),
            },
            "workspace": input.workspace,
        },
    })
}
