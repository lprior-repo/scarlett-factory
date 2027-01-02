//! Dataset items answered by an agent.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::{sleep, timeout};

use super::super::super::{
    responses::{input_messages, text_turn, turn_model},
    stored_agents::models::Selections,
    contract::agent_api::stored_scope::StoredScope,
};
use super::output_processor::ProcessorError;
use super::*;

const DEFAULT_ITEM_TIMEOUT_MS: u64 = 10 * 60 * 1_000;
const MAX_RETRIES: u64 = 10;
const ERROR_BODY_LIMIT: usize = 64 * 1024;

/// What a claimed job needs to run its item on an agent, saved with the job so a
/// restarted server continues with the same settings.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in super::super) struct AgentRun {
    pub(super) id: String,
    pub(super) model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) principal: Option<String>,
    pub(super) item_timeout_ms: u64,
    pub(super) max_retries: u64,
    /// Read by the claim query.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_concurrency: Option<u64>,
    /// The authenticated project the experiment was created under. The
    /// background worker has no request extensions, so the scope is saved
    /// with the run and restored when the job is claimed. Absent means the
    /// experiment was created without a project scope and its agent calls
    /// stay unbilled rather than being charged to a guessed project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<PersistedScope>,
}

/// The project identity saved with an agent experiment so its background
/// worker can bill provider sends to the project that created it.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in super::super) struct PersistedScope {
    pub(super) org_id: String,
    pub(super) project_id: uuid::Uuid,
}

impl PersistedScope {
    pub(super) fn to_scope(&self) -> super::contract::ProjectScope {
        super::contract::ProjectScope::new(self.org_id.clone(), self.project_id)
    }
}

impl AgentRun {
    pub(in super::super) async fn admit(
        pool: &PgPool,
        selections: Option<&Selections>,
        stored_scope: Option<&StoredScope>,
        id: &str,
        request: &Value,
        headers: &HeaderMap,
        project_scope: Option<&super::contract::ProjectScope>,
    ) -> Result<Self, Response> {
        if request
            .get("agentVersion")
            .is_some_and(|version| !version.is_null())
        {
            return Err(issue(
                headers,
                "agentVersion",
                "Built-in agents have no saved versions. Leave agentVersion out",
            ));
        }
        let requested = request.get("agentModel").and_then(|model| {
            Some(format!(
                "{}/{}",
                model["provider"].as_str()?,
                model["modelId"].as_str()?
            ))
        });
        let item_timeout_ms = whole_number(request, "itemTimeout", 1..=i64::MAX as u64, headers)?
            .unwrap_or(DEFAULT_ITEM_TIMEOUT_MS);
        let max_retries =
            whole_number(request, "maxRetries", 0..=MAX_RETRIES, headers)?.unwrap_or(0);
        let max_concurrency =
            whole_number(request, "maxConcurrency", 1..=i64::MAX as u64, headers)?;
        Ok(Self {
            id: id.to_owned(),
            principal: stored_scope.map(|scope| scope.user_id().to_owned()),
            model: turn_model(pool, selections, stored_scope, id, requested.as_deref(), headers).await?,
            item_timeout_ms,
            max_retries,
            max_concurrency,
            scope: project_scope.map(|scope| PersistedScope {
                org_id: scope.org_id().to_owned(),
                project_id: scope.project_id(),
            }),
        })
    }

    /// The outcome and how many retries it took.
    pub(in super::super) async fn execute(
        &self,
        project: &ProjectReads,
        input: &Value,
        request_context: Option<&Value>,
        scope: Option<&super::contract::ProjectScope>,
    ) -> (Result<Value, ProcessorError>, i32) {
        let Some(messages) = messages(input) else {
            return (Err(ProcessorError::Input(INPUT_HELP)), 0);
        };
        let mut retries = 0_i32;
        loop {
            let outcome = self.attempt(project, &messages, request_context, scope).await;
            if outcome.is_ok() || u64::from(retries.unsigned_abs()) >= self.max_retries {
                return (outcome, retries);
            }
            retries += 1;
            sleep(Duration::from_secs(1 << retries.min(5))).await;
        }
    }

    async fn attempt(
        &self,
        project: &ProjectReads,
        messages: &[Value],
        request_context: Option<&Value>,
        scope: Option<&super::contract::ProjectScope>,
    ) -> Result<Value, ProcessorError> {
        let headers = HeaderMap::new();
        let turn = text_turn(
            project,
            &self.id,
            &self.model,
            text_turn_body(messages, request_context),
            &headers,
            scope,
        );
        match timeout(Duration::from_millis(self.item_timeout_ms), turn).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(response)) => Err(ProcessorError::Agent(error_message(response).await)),
            Err(_) => Err(ProcessorError::Agent(format!(
                "The agent did not answer within {} ms",
                self.item_timeout_ms
            ))),
        }
    }
}

const INPUT_HELP: &str =
    "An agent item needs text: a string, a list of messages, or an object with messages";

pub(super) fn validate(input: &Value) -> Result<(), ProcessorError> {
    messages(input)
        .map(|_| ())
        .ok_or(ProcessorError::Input(INPUT_HELP))
}

fn text_turn_body(messages: &[Value], request_context: Option<&Value>) -> Value {
    let mut body = json!({"messages": messages});
    if let Some(context) = request_context.filter(|context| context.is_object()) {
        body["requestContext"] = context.clone();
    }
    body
}

fn messages(input: &Value) -> Option<Vec<Value>> {
    input_messages(input.get("messages").unwrap_or(input))
}

pub(super) fn whole_number(
    request: &Value,
    field: &str,
    range: std::ops::RangeInclusive<u64>,
    headers: &HeaderMap,
) -> Result<Option<u64>, Response> {
    match request.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|value| range.contains(value))
            .map(Some)
            .ok_or_else(|| {
                let message = if *range.end() == i64::MAX as u64 {
                    format!("Expected a whole number of at least {}", range.start())
                } else {
                    format!(
                        "Expected a whole number from {} to {}",
                        range.start(),
                        range.end()
                    )
                };
                issue(headers, field, &message)
            }),
    }
}

pub(super) fn issue(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

async fn error_message(response: Response) -> String {
    let status = response.status();
    axum::body::to_bytes(response.into_body(), ERROR_BODY_LIMIT)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|body| body["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("The agent run failed with status {status}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_turn_body_carries_only_object_context() {
        let messages = [json!({"role":"user","content":"hi"})];
        let context = json!({"region":"eu"});
        assert_eq!(
            text_turn_body(&messages, Some(&context)),
            json!({"messages":messages,"requestContext":{"region":"eu"}})
        );
        for context in [None, Some(&json!(null)), Some(&json!("eu"))] {
            assert_eq!(
                text_turn_body(&messages, context),
                json!({"messages":messages})
            );
        }
    }
}
