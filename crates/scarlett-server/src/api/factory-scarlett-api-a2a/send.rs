use super::*;
#[allow(clippy::too_many_arguments)]
pub(super) async fn message_send(
    storage: &ProjectReads,
    parts: Parts,
    agent_id: &str,
    agent: Value,
    rpc: RpcRequest,
    version: Version,
    streaming: bool,
    headers: &HeaderMap,
) -> Response {
    let Some(message_value) = rpc
        .params
        .get("message")
        .filter(|message| message.is_object())
    else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: message must be an object"),
        );
    };
    let Some(message_id) = message_value
        .get("messageId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: messageId is required"),
        );
    };
    let configuration = rpc.params.get("configuration").and_then(Value::as_object);
    if configuration.is_some_and(|configuration| {
        configuration
            .get("blocking")
            .is_some_and(|value| !value.is_boolean())
            || configuration
                .get("returnImmediately")
                .is_some_and(|value| !value.is_boolean())
            || configuration
                .get("historyLength")
                .is_some_and(|value| nonnegative_integer(value).is_none())
            || configuration
                .get("acceptedOutputModes")
                .is_some_and(|value| {
                    !value
                        .as_array()
                        .is_some_and(|items| items.iter().all(Value::is_string))
                })
            || configuration
                .get("taskPushNotificationConfig")
                .is_some_and(|value| !value.is_object())
            || configuration
                .get("pushNotificationConfig")
                .is_some_and(|value| !value.is_object())
    }) {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: invalid message configuration"),
        );
    }
    if rpc
        .params
        .get("configuration")
        .and_then(Value::as_object)
        .is_some_and(|configuration| configuration.contains_key("taskPushNotificationConfig"))
        && version != Version::V10
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: taskPushNotificationConfig is only supported for A2A 1.0",
            ),
        );
    }
    if let Some(message_metadata) = message_value.get("metadata")
        && !message_metadata.is_object()
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: message metadata must be an object"),
        );
    }
    if message_value.get("extensions").is_some_and(|extensions| {
        !extensions
            .as_array()
            .is_some_and(|extensions| extensions.iter().all(Value::is_string))
    }) || message_value.get("referenceTaskIds").is_some_and(|ids| {
        !ids.as_array()
            .is_some_and(|ids| ids.iter().all(Value::is_string))
    }) {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: message extensions and referenceTaskIds must be string arrays",
            ),
        );
    }
    if configuration.is_some_and(|configuration| {
        configuration.keys().any(|key| {
            ![
                "acceptedOutputModes",
                "blocking",
                "returnImmediately",
                "historyLength",
                "pushNotificationConfig",
                "taskPushNotificationConfig",
                "modelId",
            ]
            .contains(&key.as_str())
        })
    }) {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: message configuration contains unsupported fields",
            ),
        );
    }
    if rpc
        .params
        .get("configuration")
        .is_some_and(|configuration| !configuration.is_object())
        || rpc
            .params
            .get("metadata")
            .is_some_and(|metadata| !metadata.is_object())
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: configuration and metadata must be objects",
            ),
        );
    }
    if message_value
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "message")
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: kind must be message"),
        );
    }
    if message_value
        .get("taskId")
        .is_some_and(|value| !value.is_string())
        || message_value
            .get("contextId")
            .is_some_and(|value| !value.is_string())
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: taskId and contextId must be strings",
            ),
        );
    }
    if message_value
        .get("taskId")
        .and_then(Value::as_str)
        .is_some_and(str::is_empty)
        || message_value
            .get("contextId")
            .and_then(Value::as_str)
            .is_some_and(str::is_empty)
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: taskId and contextId must not be empty",
            ),
        );
    }
    let Some(raw_role) = message_value.get("role").and_then(Value::as_str) else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: role is required"),
        );
    };
    let role = match raw_role {
        "user" | "ROLE_USER" if version == Version::V10 => "user",
        "user" if version == Version::V03 => "user",
        _ => {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32602, "Invalid params: role must be user or agent"),
            );
        }
    };
    let Some(raw_parts) = message_value.get("parts").and_then(Value::as_array) else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: parts must be an array"),
        );
    };
    if raw_parts.is_empty() {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: message must contain at least one supported part",
            ),
        );
    }
    let (normalized_parts, generate_parts) = match message_parts(raw_parts, version) {
        Ok(parts) => parts,
        Err(message) => return rpc_error(headers, rpc.id, RpcError::new(-32602, message)),
    };
    if generate_parts.as_array().is_none_or(Vec::is_empty) {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: message must contain at least one supported part",
            ),
        );
    }
    let task_id = message_value
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let existing = match load_task(&storage.pool, agent_id, &task_id).await {
        Ok(task) => task,
        Err(_) => return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    };
    if message_value.get("taskId").is_some() && existing.is_none() {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32001, format!("Task not found: {task_id}")),
        );
    }
    if let Some(task) = &existing {
        let Some(stored_context) = task.get("contextId").and_then(Value::as_str) else {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32603, "Stored task has no context id"),
            );
        };
        if message_value
            .get("contextId")
            .and_then(Value::as_str)
            .is_some_and(|given| given != stored_context)
        {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(
                    -32602,
                    "Invalid params: contextId does not match existing task",
                ),
            );
        }
    }
    if let Some(task) = &existing {
        if task.pointer("/status/state").and_then(Value::as_str) == Some("canceled") {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(
                    -32600,
                    format!(
                        "Task {task_id} is in state canceled and cannot receive another message."
                    ),
                ),
            );
        }
        let stored_resource = task.pointer("/metadata/resourceId").and_then(Value::as_str);
        if stored_resource.is_none() {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(-32603, "Stored task has no resource id"),
            );
        }
        let requested_resource = rpc
            .params
            .pointer("/metadata/resourceId")
            .and_then(Value::as_str)
            .or_else(|| {
                message_value
                    .pointer("/metadata/resourceId")
                    .and_then(Value::as_str)
            });
        if requested_resource
            .is_some_and(|resource| stored_resource.is_some_and(|stored| stored != resource))
        {
            return rpc_error(
                headers,
                rpc.id,
                RpcError::new(
                    -32602,
                    "Invalid params: resourceId does not match the existing task",
                ),
            );
        }
    }
    if existing.as_ref().is_some_and(|task| {
        task["status"]["state"] != "input-required" && task["status"]["state"] != "auth-required"
    }) {
        let state = existing
            .as_ref()
            .and_then(|task| task.pointer("/status/state"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32600,
                format!("Task {task_id} is in state {state} and cannot receive another message."),
            ),
        );
    }

    if existing
        .as_ref()
        .and_then(|task| task["history"].as_array())
        .is_some_and(|history| history.iter().any(|item| item["messageId"] == message_id))
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(
                -32602,
                "Invalid params: messageId already exists in task history",
            ),
        );
    }
    let context_id = existing
        .as_ref()
        .and_then(|task| task["contextId"].as_str())
        .or_else(|| message_value.get("contextId").and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let supplied_metadata = rpc.params.get("metadata").and_then(Value::as_object);
    let message_metadata = message_value.get("metadata").and_then(Value::as_object);
    let resource_id = existing
        .as_ref()
        .and_then(|task| task.pointer("/metadata/resourceId"))
        .and_then(Value::as_str)
        .or_else(|| {
            supplied_metadata
                .and_then(|metadata| metadata.get("resourceId").and_then(Value::as_str))
        })
        .or_else(|| {
            message_metadata.and_then(|metadata| metadata.get("resourceId").and_then(Value::as_str))
        })
        .filter(|resource| !resource.is_empty())
        .unwrap_or(agent_id)
        .to_owned();

    if rpc
        .params
        .get("metadata")
        .and_then(Value::as_object)
        .is_some_and(|metadata| {
            metadata
                .get("resourceId")
                .is_some_and(|resource| !resource.is_string())
        })
        || message_value
            .get("metadata")
            .and_then(Value::as_object)
            .is_some_and(|metadata| {
                metadata
                    .get("resourceId")
                    .is_some_and(|resource| !resource.is_string())
            })
    {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32602, "Invalid params: resourceId must be a string"),
        );
    }
    let message = normalized_message(
        message_value,
        message_id,
        role,
        normalized_parts,
        &context_id,
        &task_id,
    );

    let mut metadata = existing
        .as_ref()
        .and_then(|task| task.get("metadata"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(supplied) = supplied_metadata {
        metadata.extend(
            supplied
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    let mut metadata = Value::Object(metadata);
    metadata["resourceId"] = json!(resource_id);
    let mut history = existing
        .as_ref()
        .and_then(|task| task["history"].as_array())
        .cloned()
        .unwrap_or_default();
    history.push(message);
    let mut generation_messages = match existing.as_ref() {
        Some(task) => match task["history"].as_array().map(|messages| {
            messages
                .iter()
                .map(generator_message)
                .collect::<Option<Vec<_>>>()
        }) {
            Some(Some(messages)) => messages,
            Some(None) => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(-32603, "Existing task history cannot be resumed"),
                );
            }
            None => Vec::new(),
        },
        None => Vec::new(),
    };
    if existing.is_some() && generation_messages.is_empty() {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32603, "Existing task has no resumable user history"),
        );
    }
    generation_messages.push(json!({"role":"user","content":generate_parts}));
    let now = timestamp();
    let mut task = existing.unwrap_or_else(|| {
        json!({
            "id":task_id,
            "contextId":context_id,
            "status":{"state":"submitted","timestamp":now},
            "artifacts":[],


            "kind":"task"
        })
    });
    task["history"] = Value::Array(history);
    task["metadata"] = metadata;
    task["status"] = json!({"state":"working","timestamp":timestamp(),"message":{
        "messageId":Uuid::new_v4().to_string(),"kind":"message","role":"agent",
        "parts":[{"kind":"text","text":"Generating response..."}],"taskId":task_id,"contextId":context_id
    }});

    if configuration.is_some_and(|config| {
        config.contains_key("pushNotificationConfig")
            || config.contains_key("taskPushNotificationConfig")
    }) {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32003, "Push notifications are not supported"),
        );
    }
    let immediate = match version {
        Version::V03 => rpc.params.pointer("/configuration/blocking") == Some(&Value::Bool(false)),
        Version::V10 => {
            rpc.params.pointer("/configuration/returnImmediately") == Some(&Value::Bool(true))
        }
    };
    let length = rpc
        .params
        .pointer("/configuration/historyLength")
        .and_then(nonnegative_integer);
    let mut input = json!({"runId":task_id});
    input["messages"] = Value::Array(generation_messages);
    if let Some(model) = rpc
        .params
        .get("model")
        .or_else(|| rpc.params.pointer("/configuration/modelId"))
        .or_else(|| message_value.pointer("/metadata/modelId"))
    {
        input["model"] = model.clone();
    }
    if agent_id == "code-agent" {
        input["memory"] = json!({"thread":context_id,"resource":resource_id});
    }
    if matches!(agent_id, "code-agent" | "workflow-builder")
        && let Some(tools) = agent["tools"].as_object()
    {
        let names = tools.keys().filter(|name| {
            if agent_id == "code-agent" {
                crate::units::factory_scarlett_api_agent_generate::task_name(name).is_some()
            } else {
                crate::units::factory_scarlett_api_agents::builder_name(name).is_some()
            }
        });
        input["activeTools"] = Value::Array(names.cloned().map(Value::String).collect());
    }
    static WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);
    let Ok(permit) = WORK.try_acquire() else {
        return rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32603, "Task capacity reached"),
        );
    };
    task = match sqlx::query_scalar::<_, Value>(TASK_START)
        .bind(agent_id)
        .bind(task_type(agent_id, &task_id))
        .bind(sqlx::types::Json(&task))
        .fetch_optional(&storage.pool)
        .await
    {
        Ok(Some(saved)) => saved,
        Ok(None) => match load_task(&storage.pool, agent_id, &task_id).await {
            Ok(Some(current)) => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(
                        -32600,
                        format!(
                            "Task {task_id} is in state {} and cannot receive another message.",
                            current
                                .pointer("/status/state")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                        ),
                    ),
                );
            }
            Ok(None) => {
                return rpc_error(
                    headers,
                    rpc.id,
                    RpcError::new(-32603, "Task state could not be saved"),
                );
            }
            Err(_) => return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
        },
        Err(_) => return rpc_error(headers, rpc.id, RpcError::new(-32603, "Internal error")),
    };

    let initial = (streaming || immediate).then(|| task.clone());
    let run_storage = storage.clone();
    let run_agent = agent_id.to_owned();
    let run_id = task_id.clone();
    let work = tokio::spawn(async move {
        let _permit = permit;
        let result = generation::execute(
            &run_storage,
            &run_agent,
            &run_id,
            parts,
            input,
            task,
            streaming,
        )
        .await;
        if let Err(error) = &result {
            tracing::warn!(%error, "A2A task persistence failed");
        }
        result
    });
    if let Some(task) = initial {
        if streaming {
            return task_subscription(
                &storage.pool,
                agent_id,
                &task_id,
                rpc.id,
                version,
                headers,
                task,
            );
        }
        return result_response(headers, rpc.id, task, version, length);
    }
    match work.await {
        Ok(Ok(saved)) => result_response(headers, rpc.id, saved, version, length),
        _ => rpc_error(
            headers,
            rpc.id,
            RpcError::new(-32603, "Task execution failed"),
        ),
    }
}
fn result_response(
    headers: &HeaderMap,
    id: Value,
    task: Value,
    version: Version,
    length: Option<usize>,
) -> Response {
    let task = v1_or_v03_task(&task, version, true, length);
    rpc_success(
        headers,
        id,
        if version == Version::V10 {
            json!({"task":task})
        } else {
            task
        },
    )
}
