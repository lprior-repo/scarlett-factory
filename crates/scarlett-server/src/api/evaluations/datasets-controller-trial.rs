use std::time::Duration;

use tokio::{sync::{Semaphore, watch}, time::timeout};
use crate::units::agent_controller::{
    ControllerTurnRuntime, Registry, TurnDisposition, run_experiment_trial,
    lifecycle::{TurnAccess, TurnIdentity, bind_experiment_trial},
};

use super::{AgentRun, HeaderMap, ProjectReads, Response, StoredScope, Value, json};
use super::agent::{PersistedScope, issue, whole_number};
use super::output_processor::ProcessorError;

const MAX_TIMEOUT_MS: u64 = 600_000;
const MAX_INPUT_BYTES: usize = 128 * 1024;
static ACTIVE: Semaphore = Semaphore::const_new(4);

pub(in super::super) fn admit(
    scope: &StoredScope,
    request: &Value,
    headers: &HeaderMap,
) -> Result<AgentRun, Response> {
    if request.get("agentVersion").is_some_and(|value| !value.is_null()) {
        return Err(issue(headers, "agentVersion", "The code controller has no saved versions"));
    }
    let item_timeout_ms = whole_number(request, "itemTimeout", 1..=MAX_TIMEOUT_MS, headers)?
        .map_or(MAX_TIMEOUT_MS, |value| value);
    let max_retries = whole_number(request, "maxRetries", 0..=10, headers)?.map_or(0, |value| value);
    let max_concurrency = whole_number(request, "maxConcurrency", 1..=i64::MAX as u64, headers)?;
    let model = match request.get("agentModel").filter(|value| !value.is_null()) {
        None => String::new(),
        Some(selection) => {
            let provider = selection["provider"].as_str().filter(|value| !value.trim().is_empty() && !value.contains('/'));
            let model = selection["modelId"].as_str().filter(|value| !value.trim().is_empty());
            let (Some(provider), Some(model)) = (provider, model) else {
                return Err(issue(headers, "agentModel", "Expected a provider and model id"));
            };
            format!("{provider}/{model}")
        }
    };
    Ok(AgentRun {
        id: "code".to_owned(), model, item_timeout_ms, max_retries, max_concurrency,
        principal: Some(scope.user_id().to_owned()),
        scope: Some(PersistedScope { org_id: scope.org_id().to_owned(), project_id: scope.project_id() }),
    })
}

pub(in crate::units) async fn factory_check(
    runtime: &ControllerTurnRuntime, storage: &ProjectReads, scope: &StoredScope,
    model: (&str, &str), input: &Value, context: Option<&Value>, expected: Option<&str>,
) -> bool {
    let Some(expected) = expected else { return false; };
    let request = json!({"itemTimeout":15_000,"agentModel":{"provider":model.0,"modelId":model.1}});
    let Ok(run) = admit(scope, &request, &HeaderMap::new()) else { return false; };
    let (result, _) = execute(Some(runtime), storage, &run, input, context).await;
    result.is_ok_and(|output| output["text"].as_str().is_some_and(|text| text.trim() == expected.trim()))
}

const INPUT: ProcessorError = ProcessorError::Input("A controller trial needs a non-empty text prompt of at most 128 KiB");

fn prompt(input: &Value) -> Result<&str, ProcessorError> {
    input.as_str().or_else(|| input.get("prompt").and_then(Value::as_str))
        .or_else(|| match input.get("messages").map_or(input, |value| value).as_array()?.as_slice() {
            [message] if message["role"] == "user" => message["content"].as_str(),
            _ => None,
        })
        .filter(|text| !text.trim().is_empty() && text.len() <= MAX_INPUT_BYTES && !text.contains('\0'))
        .ok_or(INPUT)
}

pub(super) fn validate(input: &Value) -> Result<(), ProcessorError> {
    prompt(input).map(|_| ())
}

pub(in super::super) async fn execute(
    runtime: Option<&ControllerTurnRuntime>,
    storage: &ProjectReads,
    run: &AgentRun,
    input: &Value,
    context: Option<&Value>,
) -> (Result<Value, ProcessorError>, i32) {
    let Some(runtime) = runtime else {
        return (Err(ProcessorError::Input("Controller runtime is unavailable")), 0);
    };
    let text = match prompt(input) {
        Ok(text) => text,
        Err(error) => return (Err(error), 0),
    };
    let mut retries = 0_u8;
    let outcome = timeout(Duration::from_millis(run.item_timeout_ms), async {
        let _permit = ACTIVE.acquire().await.map_err(|_| ProcessorError::Input("Controller trial intake closed"))?;
        loop {
            let outcome = attempt(runtime, storage, run, text, context).await;
            if outcome.is_ok() || u64::from(retries) >= run.max_retries {
                return outcome;
            }
            retries += 1;
        }
    }).await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(_) => Err(ProcessorError::Agent(format!("Controller trial timed out after {} ms", run.item_timeout_ms))),
    };
    (outcome, i32::from(retries))
}

async fn attempt(
    runtime: &ControllerTurnRuntime,
    storage: &ProjectReads,
    run: &AgentRun,
    text: &str,
    context: Option<&Value>,
) -> Result<Value, ProcessorError> {
    let (Some(scope), Some(principal)) = (&run.scope, &run.principal) else {
        return Err(ProcessorError::Input("Saved controller trial scope is missing"));
    };
    let project = scope.project_id.to_string();
    let identity = TurnIdentity { org: &scope.org_id, principal, project: &project, access: TurnAccess::ExperimentTrial, run: None };
    let session = ulid::Ulid::new().to_string();
    let model = (!run.model.is_empty()).then_some(run.model.as_str());
    bind_experiment_trial(&storage.pool, identity, &session, model).await.map_err(|error| {
        tracing::warn!(%error, "Could not bind controller trial");
        ProcessorError::Input("Could not bind controller trial")
    })?;
    let (stop, shutdown) = watch::channel(false);
    let registry = Registry::with_shutdown_sender(shutdown, stop);
    let contextual_prompt;
    let text = if let Some(context) = context.filter(|value| value.as_object().is_some_and(|fields| !fields.is_empty())) {
        contextual_prompt = format!("Experiment prompt and context data:\n{}", json!({"prompt":text,"requestContext":context}));
        if contextual_prompt.len() > MAX_INPUT_BYTES {
            return Err(ProcessorError::Input("Controller trial prompt and context exceed 128 KiB"));
        }
        contextual_prompt.as_str()
    } else {
        text
    };
    match run_experiment_trial(runtime, &registry, storage, identity, &session, text).await {
        Ok(TurnDisposition::Complete) => output(&storage.pool, &session, scope).await,
        Ok(TurnDisposition::Failed(error) | TurnDisposition::Unknown(error)) => Err(ProcessorError::Agent(error)),
        Ok(TurnDisposition::Cancelled) => Err(ProcessorError::Input("Controller trial was cancelled")),
        Ok(TurnDisposition::Deferred { .. }) => Err(ProcessorError::Input("Controller trial was deferred")),
        Err(error) => Err(ProcessorError::Agent(error.to_string())),
    }
}

async fn output(pool: &sqlx::PgPool, session: &str, scope: &PersistedScope) -> Result<Value, ProcessorError> {
    let message = sqlx::query_as::<_, (String, Value)>(
        r#"SELECT m.id, m.content::jsonb FROM scarlett_messages m
           JOIN scarlett_threads t ON t.id=m.thread_id AND t."resourceId"=m."resourceId"
           WHERE t.id=$1 AND t."resourceId"=$2 AND t.org_id=$3 AND t.project_id=$4 AND m.role='assistant'
           ORDER BY m."createdAt" DESC, m.id DESC LIMIT 1"#,
    ).bind(session).bind(scope.project_id.to_string()).bind(&scope.org_id).bind(scope.project_id)
    .fetch_optional(pool).await.map_err(|error| {
        tracing::error!(%error, "Could not read committed controller reply");
        ProcessorError::Input("Could not read committed controller reply")
    })?;
    let Some((message_id, mut content)) = message else {
        return Err(ProcessorError::Input("Controller trial has no committed reply"));
    };
    let parts = content.get_mut("parts").map(Value::take).ok_or(ProcessorError::Input("Controller reply has no content"))?;
    let text = parts.as_array().into_iter().flatten().filter_map(|part| {
        if part["type"] != "text" { return None; }
        part["text"].as_str()
    }).collect::<String>();
    if text.is_empty() {
        return Err(ProcessorError::Input("Controller trial has no committed reply text"));
    }
    Ok(json!({"runId":session,"messageId":message_id,"text":text,"content":parts}))
}
