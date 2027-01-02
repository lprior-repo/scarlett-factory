use super::*;

pub(super) async fn resubscribe_task(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    rpc: RpcRequest,
    version: Version,
    headers: &HeaderMap,
) -> Response {
    let Some(task_id) = rpc
        .params
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: id is required"),
        );
    };
    match load_task(pool, scope, agent_id, task_id).await {
        Ok(Some(task)) => task_subscription(
            pool, scope, agent_id, task_id, rpc.id, version, headers, task,
        ),
        Ok(None) => rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32001, format!("Task not found: {task_id}")),
        ),
        Err(_) => rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    }
}

pub(super) fn task_subscription(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    task_id: &str,
    id: Value,
    version: Version,
    headers: &HeaderMap,
    task: Value,
) -> Response {
    let initial = task_subscription_initial(&task, version);
    let stream = futures_util::stream::unfold(
        (
            pool.clone(),
            scope.clone(),
            agent_id.to_owned(),
            task_id.to_owned(),
            id,
            version,
            task,
            Some(initial),
            false,
        ),
        |(pool, scope, agent_id, task_id, id, version, previous, initial, done)| async move {
            if done {
                return None;
            }
            if let Some(initial) = initial {
                let finished = task_subscription_done(&previous);
                let mut frame = task_sse_frame(&id, &initial);
                if task_subscription_terminal(&previous) {
                    frame.push_str("data: [DONE]\n\n");
                }
                return Some((
                    Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(frame)),
                    (
                        pool, scope, agent_id, task_id, id, version, previous, None, finished,
                    ),
                ));
            }
            if task_subscription_done(&previous) {
                return None;
            }
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                match load_task(&pool, &scope, &agent_id, &task_id).await {
                    Ok(Some(current)) if current != previous => {
                        let finished = task_subscription_done(&current);
                        let mut frame = task_update_frame(&id, &previous, &current, version);
                        if task_subscription_terminal(&current) {
                            frame.push_str("data: [DONE]\n\n");
                        }
                        return Some((
                            Ok(axum::body::Bytes::from(frame)),
                            (
                                pool, scope, agent_id, task_id, id, version, current, None,
                                finished,
                            ),
                        ));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        let frame = task_sse_error_frame(
                            &id,
                            RpcError::new(-32001, format!("Task not found: {task_id}")),
                        );
                        return Some((
                            Ok(axum::body::Bytes::from(frame)),
                            (
                                pool, scope, agent_id, task_id, id, version, previous, None, true,
                            ),
                        ));
                    }
                    Err(_) => {
                        let frame =
                            task_sse_error_frame(&id, RpcError::new(-32603, "Internal error"));
                        return Some((
                            Ok(axum::body::Bytes::from(frame)),
                            (
                                pool, scope, agent_id, task_id, id, version, previous, None, true,
                            ),
                        ));
                    }
                }
            }
        },
    );
    let mut response = raw_response(StatusCode::OK, Body::from_stream(stream), headers);
    response
        .headers_mut()
        .insert("X-Accel-Buffering", HeaderValue::from_static("no"));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    if let Ok(value) = HeaderValue::from_str("A2A-Version, Origin") {
        response.headers_mut().insert(header::VARY, value);
    }
    response
}

fn task_subscription_done(task: &Value) -> bool {
    task_subscription_terminal(task)
        || matches!(
            task.pointer("/status/state").and_then(Value::as_str),
            Some("input-required" | "auth-required")
        )
}

fn task_subscription_terminal(task: &Value) -> bool {
    matches!(
        task.pointer("/status/state").and_then(Value::as_str),
        Some("completed" | "failed" | "canceled" | "rejected")
    )
}

fn task_sse_frame(id: &Value, result: &Value) -> String {
    let body = json!({"jsonrpc":"2.0","id":id,"result":result});
    match serde_json::to_string(&body) {
        Ok(body) => format!("data: {body}\n\n"),
        Err(_) => format!(
            "data: {}\n\n",
            RpcError::new(-32603, "Internal error").body(id.clone())
        ),
    }
}

fn task_sse_error_frame(id: &Value, error: RpcError) -> String {
    format!("data: {}\n\n", error.body(id.clone()))
}

fn task_subscription_initial(task: &Value, version: Version) -> Value {
    let result = v1_or_v03_task(task, version, true, None);
    if version == Version::V10 {
        json!({"task":result})
    } else {
        result
    }
}

fn task_update_frame(id: &Value, previous: &Value, current: &Value, version: Version) -> String {
    let mut frame = String::new();
    let old_artifacts = previous
        .get("artifacts")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if let Some(artifacts) = current.get("artifacts").and_then(Value::as_array) {
        let last_changed = artifacts
            .iter()
            .rposition(|artifact| !old_artifacts.contains(artifact));
        for (index, artifact) in artifacts
            .iter()
            .enumerate()
            .filter(|(_, artifact)| !old_artifacts.contains(artifact))
        {
            let final_chunk = task_subscription_terminal(current) && last_changed == Some(index);
            let update = json!({"kind":"artifact-update","taskId":current["id"],"contextId":current["contextId"],"artifact":artifact,"lastChunk":final_chunk});
            let result = if version == Version::V10 {
                json!({"artifactUpdate":{"taskId":update["taskId"],"contextId":update["contextId"],"artifact":v1_artifact(artifact),"lastChunk":final_chunk,"metadata":artifact.get("metadata")}})
            } else {
                update
            };
            frame.push_str(&task_sse_frame(id, &result));
        }
    }
    if previous.get("status") != current.get("status") {
        let status = &current["status"];
        let final_state = task_subscription_done(current);
        let update = if version == Version::V10 {
            json!({"statusUpdate":{"taskId":current["id"],"contextId":current["contextId"],"status":{"state":v1_state(status["state"].as_str().unwrap_or_default()),"message":status.get("message").filter(|message| !message.is_null()).map(v1_message),"timestamp":status["timestamp"]},"final":final_state,"metadata":status.get("metadata")}})
        } else {
            json!({"kind":"status-update","taskId":current["id"],"contextId":current["contextId"],"status":status,"final":final_state})
        };
        frame.push_str(&task_sse_frame(id, &update));
    }
    frame
}
