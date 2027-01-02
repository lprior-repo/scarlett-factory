use super::*;

pub(super) async fn cancel_task(
    storage: &ProjectReads,
    scope: &ProjectScope,
    agent_id: &str,
    rpc: RpcRequest,
    version: Version,
    headers: &HeaderMap,
) -> Response {
    let Some(task_id) = task_id(&rpc.params) else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: id is required"),
        );
    };
    let pool = &storage.pool;
    let existing = match load_task(pool, scope, agent_id, task_id).await {
        Ok(Some(task)) => task,
        Ok(None) => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32001, format!("Task not found: {task_id}")),
            );
        }
        Err(_) => return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    };
    if terminal(&existing) {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32002, format!("Task not cancelable: {task_id}")),
        );
    }
    let canceled = match sqlx::query_scalar::<_, Value>(TASK_CANCEL)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(agent_id)
        .bind(task_id)
        .bind(sqlx::types::Json(json!({
            "state":"canceled",
            "timestamp":timestamp(),
            "message":{"messageId":Uuid::new_v4().to_string(),"kind":"message","role":"agent","parts":[{"kind":"text","text":"Task cancelled by request."}]}
        })))
        .fetch_optional(pool)
        .await
    {
        Ok(Some(task)) => task,
        Ok(None) => match load_task(pool, scope, agent_id, task_id).await {
            Ok(Some(_)) => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(-32002, format!("Task not cancelable: {task_id}")),
                );
            }
            Ok(None) => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(-32001, format!("Task not found: {task_id}")),
                );
            }
            Err(_) => {
                return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error"));
            }
        },
        Err(_) => return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    };
    abort_scoped_run(storage, scope, agent_id, task_id).await;
    rpc_success(
        headers,
        rpc.id,
        v1_or_v03_task(&canceled, version, true, None),
    )
}

async fn abort_scoped_run(
    storage: &ProjectReads,
    scope: &ProjectScope,
    agent_id: &str,
    task_id: &str,
) {
    let owned = load_task(&storage.pool, scope, agent_id, task_id)
        .await
        .ok()
        .flatten()
        .is_some();
    if owned {
        use crate::units::factory_scarlett_api_agent_subscribe as runs;
        let _ = runs::abort_run(runs::storage_instance_id(storage), agent_id, task_id).await;
    }
}

pub(super) async fn get_task(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    rpc: RpcRequest,
    version: Version,
    headers: &HeaderMap,
) -> Response {
    let Some(task_id) = task_id(&rpc.params) else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: id is required"),
        );
    };
    let history_length = match rpc.params.get("historyLength") {
        None => None,
        Some(value) => match nonnegative_integer(value) {
            Some(length) => Some(length),
            None => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(
                        -32602,
                        "Invalid params: historyLength must be a non-negative integer",
                    ),
                );
            }
        },
    };
    match load_task(pool, scope, agent_id, task_id).await {
        Ok(Some(task)) => rpc_success(
            headers,
            rpc.id,
            v1_or_v03_task(&task, version, true, history_length),
        ),
        Ok(None) => rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32001, format!("Task not found: {task_id}")),
        ),
        Err(_) => rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    }
}

pub(super) async fn list_tasks(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    rpc: RpcRequest,
    version: Version,
    headers: &HeaderMap,
) -> Response {
    if version != Version::V10 {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32601, format!("Method not found: {}", rpc.method)),
        );
    }
    let params = &rpc.params;
    let page_size = match params.get("pageSize") {
        None => PAGE_SIZE_DEFAULT,
        Some(value) => match nonnegative_integer(value).filter(|n| (1..=100).contains(n)) {
            Some(size) => size,
            None => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(
                        -32602,
                        "Invalid params: pageSize must be an integer from 1 to 100",
                    ),
                );
            }
        },
    };
    let offset = match params.get("pageToken") {
        None => 0,
        Some(Value::String(token)) => parse_page_token(token),
        Some(_) => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32602, "Invalid params: pageToken must be a string"),
            );
        }
    };
    let status = match params.get("status") {
        Some(Value::String(status)) if !status.is_empty() => Some(normalize_status(status)),
        Some(Value::String(_)) | Some(Value::Number(_)) | None => None,
        Some(_) => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32602, "Invalid params: status must be a string or number"),
            );
        }
    };
    let context = match params.get("contextId") {
        None => None,
        Some(Value::String(context)) if !context.is_empty() => Some(context.as_str()),
        Some(Value::String(_)) => None,
        Some(_) => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32602, "Invalid params: contextId must be a string"),
            );
        }
    };
    let timestamp_after = match params.get("statusTimestampAfter") {
        None => None,
        Some(Value::String(timestamp)) => parse_timestamp(timestamp),
        Some(_) => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(
                    -32602,
                    "Invalid params: statusTimestampAfter must be a string",
                ),
            );
        }
    };
    let include_artifacts = match params.get("includeArtifacts") {
        None => false,
        Some(Value::Bool(include)) => *include,
        Some(_) => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32602, "Invalid params: includeArtifacts must be a boolean"),
            );
        }
    };
    let history_length = match params.get("historyLength") {
        None => None,
        Some(value) => match nonnegative_integer(value) {
            Some(length) => Some(length),
            None => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(
                        -32602,
                        "Invalid params: historyLength must be a non-negative integer",
                    ),
                );
            }
        },
    };
    let (offset, page_size) = match (offset, i64::try_from(page_size)) {
        (offset, Ok(page_size)) => (offset, page_size),
        _ => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(
                    -32602,
                    "Invalid params: pagination values exceed database limits",
                ),
            );
        }
    };
    let (total_size, tasks) = match load_tasks(
        pool,
        scope,
        agent_id,
        context,
        status.as_deref(),
        timestamp_after,
        page_size,
        offset,
    )
    .await
    {
        Ok(result) => result,
        Err(_) => return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    };
    let next_offset = offset.saturating_add(i64::try_from(tasks.len()).unwrap_or(i64::MAX));
    let next = if next_offset < total_size {
        next_offset.to_string()
    } else {
        String::new()
    };
    let tasks = tasks
        .iter()
        .map(|task| v1_task(task, include_artifacts, history_length))
        .collect::<Vec<_>>();
    rpc_success(
        headers,
        rpc.id,
        json!({"tasks":tasks,"nextPageToken":next,"pageSize":page_size,"totalSize":total_size}),
    )
}

fn task_id(params: &Value) -> Option<&str> {
    params
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

fn terminal(task: &Value) -> bool {
    matches!(
        task.pointer("/status/state").and_then(Value::as_str),
        Some("completed" | "failed" | "canceled" | "rejected")
    )
}

pub(super) fn nonnegative_integer(value: &Value) -> Option<usize> {
    let number = value.as_number()?;
    if let Some(integer) = number.as_u64() {
        return usize::try_from(integer).ok();
    }
    let value = number.as_f64()?;
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > usize::MAX as f64 {
        return None;
    }
    Some(value as usize)
}

fn parse_page_token(token: &str) -> i64 {
    let token = token.trim_start();
    let (digits, negative) = if let Some(digits) = token.strip_prefix('-') {
        (digits, true)
    } else if let Some(digits) = token.strip_prefix('+') {
        (digits, false)
    } else {
        (token, false)
    };
    let digit_count = digits.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 || negative {
        return 0;
    }
    digits[..digit_count].parse::<i64>().unwrap_or(i64::MAX)
}

fn normalize_status(status: &str) -> String {
    status
        .strip_prefix("TASK_STATE_")
        .unwrap_or(status)
        .to_ascii_lowercase()
        .replace('_', "-")
}

fn parse_timestamp(timestamp: &str) -> Option<i64> {
    let millis = chrono::DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|value| value.timestamp_millis())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|value| value.and_utc().timestamp_millis())
        })
        .or_else(|| {
            ["%Y-%m-%d", "%Y-%m", "%Y"].iter().find_map(|format| {
                chrono::NaiveDate::parse_from_str(timestamp, format)
                    .ok()
                    .and_then(|date| date.and_hms_opt(0, 0, 0))
                    .map(|date| date.and_utc().timestamp_millis())
            })
        })?;
    (millis.unsigned_abs() <= 8_640_000_000_000_000_u64).then_some(millis)
}

pub(super) async fn load_task(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    task_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar::<_, Value>(TASK_LOAD)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(agent_id)
        .bind(task_id)
        .fetch_optional(pool)
        .await
}

async fn load_tasks(
    pool: &PgPool,
    scope: &ProjectScope,
    agent_id: &str,
    context_id: Option<&str>,
    status: Option<&str>,
    status_timestamp_after: Option<i64>,
    page_size: i64,
    offset: i64,
) -> Result<(i64, Vec<Value>), sqlx::Error> {
    let total = sqlx::query_scalar::<_, i64>(TASK_LIST_COUNT)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(agent_id)
        .bind(context_id)
        .bind(status)
        .bind(status_timestamp_after)
        .fetch_one(pool)
        .await?;
    let rows = sqlx::query_scalar::<_, Value>(TASK_LIST)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(agent_id)
        .bind(context_id)
        .bind(status)
        .bind(status_timestamp_after)
        .bind(page_size)
        .bind(offset)
        .fetch_all(pool)
        .await?;
    Ok((total, rows))
}
