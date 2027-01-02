use super::*;
use crate::units::{
    factory_scarlett_api_agent_generate as generate, factory_scarlett_api_agent_subscribe as runs,
};
use std::time::Duration;

pub(super) async fn execute(
    storage: &ProjectReads,
    scope: ProjectScope,
    stored_scope: StoredScope,
    agent_id: &str,
    task_id: &str,
    parts: Parts,
    input: Value,
    mut task: Value,
    streaming: bool,
) -> Result<Value, sqlx::Error> {
    let generation = dispatch(
        storage,
        &scope,
        &stored_scope,
        agent_id,
        parts,
        input,
        streaming,
    );
    let outcome = tokio::select! {
        result = generation => result,
        _ = tokio::time::sleep(Duration::from_secs(180)) => {
            abort_owned(storage, &scope, agent_id, task_id).await;
            Err("Agent task timed out".to_owned())
        },
        saved = wait_for_cancel(&storage.pool, &scope, agent_id, task_id) => {
            abort_owned(storage, &scope, agent_id, task_id).await;
            return saved;
        }
    };
    match outcome {
        Ok(text) => {
            if !text.is_empty() {
                let Some(artifacts) = task["artifacts"].as_array_mut() else {
                    return Err(sqlx::Error::Protocol("Task artifacts are invalid".into()));
                };
                artifacts.push(json!({"artifactId":format!("{task_id}:response"),"name":"response.txt","parts":[{"kind":"text","text":text}]}));
            }
            task["status"] = json!({"state":"completed","timestamp":timestamp()});
        }
        Err(error) => task_failed(&mut task, &error),
    }
    match sqlx::query_scalar::<_, Value>(TASK_COMPLETE)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(agent_id)
        .bind(task_id)
        .bind(sqlx::types::Json(&task))
        .bind(outcome_state(&task))
        .fetch_optional(&storage.pool)
        .await?
    {
        Some(saved) => Ok(saved),
        None => load_task(&storage.pool, &scope, agent_id, task_id)
            .await?
            .ok_or(sqlx::Error::RowNotFound),
    }
}

fn outcome_state(task: &Value) -> &str {
    task.pointer("/status/state")
        .and_then(Value::as_str)
        .unwrap_or("failed")
}

async fn abort_owned(storage: &ProjectReads, scope: &ProjectScope, agent_id: &str, task_id: &str) {
    let _ = runs::abort_run_scoped(
        runs::storage_instance_id(storage),
        (scope.org_id(), scope.project_id()),
        agent_id,
        task_id,
    )
    .await;
}

async fn wait_for_cancel(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    task_id: &str,
) -> Result<Value, sqlx::Error> {
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let task = load_task(pool, scope, agent_id, task_id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        if task["status"]["state"] == "canceled" {
            return Ok(task);
        }
    }
}

async fn dispatch(
    storage: &ProjectReads,
    scope: &ProjectScope,
    stored_scope: &StoredScope,
    agent_id: &str,
    mut parts: Parts,
    mut input: Value,
    streaming: bool,
) -> Result<String, String> {
    if agent_id == "code-agent"
        && input.get("model").is_none()
        && let Some(model) = crate::units::factory_personal_models::get(
            &storage.pool,
            scope.org_id(),
            parts
                .extensions
                .get::<ApiPrincipal>()
                .map(ApiPrincipal::user_id)
                .unwrap_or_default(),
        )
        .await
        .map_err(|_| "Default model storage is unavailable")?
        .model_id
    {
        input["model"] = Value::String(model);
    }
    let action = if streaming || agent_id == "code-agent" {
        "stream"
    } else {
        "generate"
    };
    let encoded = encode_path_segment(agent_id);
    parts.method = Method::POST;
    parts.uri = format!("/api/agents/{encoded}/{action}")
        .parse::<Uri>()
        .map_err(|_| "Invalid agent id")?;
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::TRANSFER_ENCODING);
    parts.extensions.insert(scope.clone());
    parts.extensions.insert(stored_scope.clone());
    let judge = parts
        .extensions
        .get::<crate::units::factory_stored_judge_runtime::StoredJudgeConfig>()
        .cloned()
        .map(Extension);
    #[cfg(test)]
    let endpoint_override = parts
        .extensions
        .get::<generate::ProviderEndpointOverride>()
        .cloned()
        .map(Extension);
    let request = Request::from_parts(parts, Body::from(input.to_string()));
    let response = generate::dispatch(
        storage.clone(),
        judge,
        #[cfg(test)]
        endpoint_override,
        request,
        None,
        None,
    )
    .await;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), STREAM_RESPONSE_LIMIT)
        .await
        .map_err(|_| "Agent execution response could not be read")?;
    if !status.is_success() {
        return Err(generation_error(&bytes)
            .unwrap_or_else(|| format!("Agent execution failed with HTTP {}", status.as_u16())));
    }
    if action == "stream" {
        return stream_output(&bytes);
    }
    let mut output: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Agent execution returned invalid JSON")?;
    match output.get_mut("text").map(Value::take) {
        Some(Value::String(text)) => Ok(text),
        _ => Err("Agent execution did not return text output".into()),
    }
}

fn encode_path_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    encoded
}

fn task_failed(task: &mut Value, message: &str) {
    task["status"] = json!({"state":"failed","timestamp":timestamp(),"message":{
        "kind":"message","messageId":Uuid::new_v4().to_string(),"role":"agent","taskId":task["id"],"contextId":task["contextId"],"parts":[{"kind":"text","text":message}]
    }});
}

fn generation_error(bytes: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    value
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn stream_output(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "Agent stream was not UTF-8".to_owned())?;
    let mut output = String::new();
    let mut failure = None;
    let mut finished = false;
    let mut done = false;
    let mut data = String::new();
    for line in text.split(['\r', '\n']) {
        if line.is_empty() {
            consume_stream_event(&data, &mut output, &mut failure, &mut finished, &mut done)?;
            data.clear();
            continue;
        }
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        }
    }
    consume_stream_event(&data, &mut output, &mut failure, &mut finished, &mut done)?;
    if let Some(error) = failure {
        return Err(error);
    }
    if !finished || !done {
        return Err("Agent stream ended before the run finished".to_owned());
    }
    Ok(output)
}

fn consume_stream_event(
    data: &str,
    output: &mut String,
    failure: &mut Option<String>,
    finished: &mut bool,
    done: &mut bool,
) -> Result<(), String> {
    if data.is_empty() {
        return Ok(());
    }
    if data == "[DONE]" {
        *done = true;
        return Ok(());
    }
    let event: Value =
        serde_json::from_str(data).map_err(|_| "Agent stream contained invalid JSON".to_owned())?;
    match event["type"].as_str() {
        Some("text-delta" | "text") => {
            if let Some(delta) = event.pointer("/payload/text").and_then(Value::as_str) {
                output.push_str(delta);
            }
        }
        Some("error") => {
            *failure = event
                .pointer("/payload/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| Some("Agent stream failed".to_owned()));
        }
        Some("finish") => {
            *finished = true;
            if output.is_empty()
                && let Some(text) = event
                    .pointer("/payload/output/text")
                    .and_then(Value::as_str)
            {
                output.push_str(text);
            }
            if event
                .pointer("/payload/stepResult/reason")
                .and_then(Value::as_str)
                == Some("error")
            {
                *failure = event
                    .pointer("/payload/output/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| Some("Agent execution finished with an error".to_owned()));
            }
        }
        _ => {}
    }
    Ok(())
}
