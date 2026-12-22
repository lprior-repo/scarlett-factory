use super::*;
use crate::units::{
    factory_scarlett_api_agent_generate as generate, factory_scarlett_api_agent_subscribe as runs,
};
use std::{future::Future, time::Duration};
pub(super) async fn execute(
    storage: &ProjectReads,
    agent_id: &str,
    task_id: &str,
    parts: Parts,
    input: Value,
    mut task: Value,
    streaming: bool,
) -> Result<Value, sqlx::Error> {
    let generation = dispatch(storage, agent_id, parts, input, streaming);
    let outcome = tokio::select! {
    result=generation=>result,
    _=tokio::time::sleep(Duration::from_secs(180))=>{
    let _=runs::abort_run(runs::storage_instance_id(storage),agent_id,task_id).await;
    Err("Agent task timed out".to_owned())
    },
    saved=wait_for_cancel(&storage.pool,agent_id,task_id)=>{
    let _=runs::abort_run(runs::storage_instance_id(storage),agent_id,task_id).await;
    return saved;
    }
    };
    match outcome {
        Ok(text) => {
            if !text.is_empty() {
                task["artifacts"].as_array_mut().ok_or(sqlx::Error::RowNotFound)?.push(json!({"artifactId":format!("{task_id}:response"),"name":"response.txt","parts":[{"kind":"text","text":text}]}));
            }
            task["status"] = json!({"state":"completed","timestamp":timestamp()});
        }
        Err(error) => task_failed(&mut task, &error),
    }
    match sqlx::query_scalar::<_, Value>(TASK_COMPLETE)
        .bind(agent_id)
        .bind(task_type(agent_id, task_id))
        .bind(sqlx::types::Json(&task))
        .fetch_optional(&storage.pool)
        .await?
    {
        Some(saved) => Ok(saved),
        None => load_task(&storage.pool, agent_id, task_id)
            .await?
            .ok_or(sqlx::Error::RowNotFound),
    }
}
fn wait_for_cancel<'a>(
    pool: &'a PgPool,
    agent_id: &'a str,
    task_id: &'a str,
) -> impl Future<Output = Result<Value, sqlx::Error>> + Send + 'a {
    async move {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let task = load_task(pool, agent_id, task_id)
                .await?
                .ok_or(sqlx::Error::RowNotFound)?;
            if task["status"]["state"] == "canceled" {
                return Ok(task);
            }
        }
    }
}
fn dispatch<'a>(
    storage: &'a ProjectReads,
    agent_id: &'a str,
    mut parts: Parts,
    mut input: Value,
    streaming: bool,
) -> impl Future<Output = Result<String, String>> + Send + 'a {
    async move {
        if agent_id == "code-agent"
            && input.get("model").is_none()
            && let Some(model) =
                crate::units::factory_personal_models::get(&storage.pool, "local", "local")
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
        parts.uri = format!("/api/agents/{encoded}/{action}")
            .parse::<Uri>()
            .map_err(|_| "Invalid agent id")?;
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::TRANSFER_ENCODING);
        let request = Request::from_parts(parts, axum::body::Body::from(input.to_string()));
        let response = generate::handle(
            Extension(storage.clone()),
            request.extensions().get().cloned().map(Extension),
            #[cfg(test)]
            request.extensions().get().cloned().map(Extension),
            request,
        )
        .await;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), STREAM_RESPONSE_LIMIT)
            .await
            .map_err(|_| "Agent execution response could not be read")?;
        if !status.is_success() {
            return Err(generation_error(&bytes).unwrap_or_else(|| {
                format!("Agent execution failed with HTTP {}", status.as_u16())
            }));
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
            if output.is_empty() {
                if let Some(text) = event
                    .pointer("/payload/output/text")
                    .and_then(Value::as_str)
                {
                    output.push_str(text);
                }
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
