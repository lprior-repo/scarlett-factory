use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct ContextInput<'a> {
    pub user_id: &'a str,
    pub org_id: &'a str,
    pub session_id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub state: Value,
    pub identity_id: &'a str,
    pub owner_id: &'a str,
    pub model_id: Option<&'a str>,
    pub workspace: Value,
}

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
                "modelId": match input.model_id {
                    Some(model_id) => model_id,
                    None => "",
                },
            },
            "workspace": input.workspace,
        },
    })
}
