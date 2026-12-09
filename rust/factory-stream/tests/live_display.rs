use serde_json::{json, Value};

mod reducer {
    use serde_json::{Value, json};

    pub struct LiveDisplayReducer {
        state: Value,
        token_total: Value,
        last_om_status: Option<Value>,
    }

    impl LiveDisplayReducer {
        pub fn new(initial_display: Value, token_total: Value) -> Self {
            Self {
                state: initial_display,
                token_total,
                last_om_status: None,
            }
        }

        pub fn apply(&mut self, event: &Value) -> bool {
            let event_type = event.get("type").and_then(Value::as_str);
            let changed = match event_type {
                Some("agent_start") => self.handle_agent_start(),
                Some("agent_end") => self.handle_agent_end(event),
                Some("message_start") => self.handle_message_start(event),
                Some("message_update") => self.handle_message_update(event),
                Some("message_end") => false,
                Some("tool_input_start") => self.handle_tool_input_start(event),
                Some("tool_input_delta") => self.handle_tool_input_delta(event),
                Some("tool_input_end") => self.handle_tool_input_end(event),
                Some("tool_start") => self.handle_tool_start(event),
                Some("tool_update") => self.handle_tool_update(event),
                Some("tool_end") => self.handle_tool_end(event),
                Some("shell_output") => self.handle_shell_output(event),
                Some("tool_approval_required") => self.handle_tool_approval_required(event),
                Some("tool_suspended") => self.handle_tool_suspended(event),
                Some("tool_suspension_cancelled") => self.handle_tool_suspension_cancelled(event),
                Some("subagent_start") => self.handle_subagent_start(event),
                Some("subagent_text_delta") => self.handle_subagent_text_delta(event),
                Some("subagent_tool_start") => self.handle_subagent_tool_start(event),
                Some("subagent_tool_end") => self.handle_subagent_tool_end(event),
                Some("subagent_end") => self.handle_subagent_end(event),
                Some("om_status") => self.handle_om_status(event),
                Some("om_observation_start") => self.handle_om_observation_start(event),
                Some("om_observation_end") => self.handle_om_observation_end(event),
                Some("om_observation_failed") => self.handle_om_observation_failed(),
                Some("om_reflection_start") => self.handle_om_reflection_start(event),
                Some("om_reflection_end") => self.handle_om_reflection_end(event),
                Some("om_reflection_failed") => self.handle_om_reflection_failed(),
                Some("om_buffering_start") => self.handle_om_buffering(event, true),
                Some("om_buffering_end") => self.handle_om_buffering(event, false),
                Some("om_buffering_failed") => self.handle_om_buffering(event, false),
                Some("om_activation") => self.handle_om_buffering(event, false),
                Some("usage_update") => self.handle_usage_update(event),
                Some("task_updated") => self.handle_task_updated(event),
                Some("follow_up_queued") => self.handle_follow_up_queued(event),
                Some("thread_changed") => self.handle_thread_changed(),
                Some("thread_created") => self.handle_thread_created(),
                Some("thread_deleted") => false,
                Some("state_changed") => self.handle_state_changed(event),
                _ => false,
            };
            changed
        }

        pub fn full_event(&self) -> Value {
            json!({
                "type": "display_state_changed",
                "displayState": self.state
            })
        }

        pub fn lean_reconnect_events(&self) -> Vec<Value> {
            let mut events = Vec::new();
            if self.is_running() {
                if let Some(msg) = self.current_message() {
                    events.push(json!({
                        "type": "message_start",
                        "message": msg
                    }));
                }
            }
            if let Some(om) = self.last_om_status.clone() {
                events.push(om);
            }
            if let Some(total) = self.token_total.get("totalTokens").and_then(Value::as_f64) {
                if total > 0.0 {
                    events.push(json!({
                        "type": "usage_update",
                        "usage": empty_usage(),
                        "total": self.token_total
                    }));
                }
            }
            events
        }

        pub fn token_total(&self) -> &Value {
            &self.token_total
        }

        fn is_running(&self) -> bool {
            self.state.get("isRunning").and_then(Value::as_bool).unwrap_or(false)
        }

        fn current_message(&self) -> Option<Value> {
            self.state.get("currentMessage").cloned()
        }

        fn handle_agent_start(&mut self) -> bool {
            let state = &mut self.state;
            state["isRunning"] = true.into();
            state["activeTools"] = json!({});
            state["toolInputBuffers"] = json!({});
            state["currentMessage"] = json!(null);
            true
        }

        fn handle_agent_end(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            state["isRunning"] = false.into();
            let suspended = event.get("reason").and_then(Value::as_str) == Some("suspended");
            if !suspended {
                let suspensions = state.get_mut("pendingSuspensions").and_then(Value::as_object_mut);
                if let Some(suspensions) = suspensions {
                    suspensions.clear();
                }
            }
            let tools = state.get_mut("activeTools").and_then(Value::as_object_mut);
            if let Some(tools) = tools {
                for (_, tool) in tools.iter_mut() {
                    let status = tool.get("status").and_then(Value::as_str);
                    if status == Some("running") || status == Some("streaming_input") {
                        tool["status"] = "error".into();
                    }
                }
            }
            state["activeSubagents"] = json!({});
            true
        }

        fn handle_message_start(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let message = event.get("message").unwrap();
            state["currentMessage"] = message.clone();
            true
        }

        fn handle_message_update(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let current_id = state.get("currentMessage")
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str);
            let event_id = event.get("id").and_then(Value::as_str);
            if current_id != event_id {
                return false;
            }
            let msg = state.get_mut("currentMessage").unwrap();
            let parts = msg.get_mut("content").unwrap().get_mut("parts").unwrap().as_array_mut().unwrap();
            let inner = event.get("event").unwrap();
            let inner_type = inner.get("type").and_then(Value::as_str);
            match inner_type {
                Some("text-delta") => {
                    let delta = inner.get("delta").and_then(Value::as_str).unwrap_or("");
                    let text_index = parts.iter().rposition(|p| p["type"] == "text");
                    match text_index {
                        Some(idx) => {
                            let existing = parts[idx].get("text").and_then(Value::as_str).unwrap_or("");
                            parts[idx]["text"] = format!("{}{}", existing, delta).into();
                        }
                        None => {
                            parts.push(json!({ "type": "text", "text": delta }));
                        }
                    }
                }
                Some("reasoning-delta") => {
                    let delta = inner.get("delta").and_then(Value::as_str).unwrap_or("");
                    let index = inner.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if index < parts.len() && parts[index]["type"] == "reasoning" {
                        let existing = parts[index].get("reasoning").and_then(Value::as_str).unwrap_or("");
                        let reasoning = format!("{}{}", existing, delta);
                        parts[index]["reasoning"] = reasoning.clone().into();
                        parts[index]["details"] = json!([{ "type": "text", "text": reasoning }]);
                    }
                }
                _ => {
                    let index = inner.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if index < parts.len() {
                        parts[index] = inner["part"].clone();
                    }
                }
            }
            true
        }

        fn handle_tool_input_start(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let tool_name = event["toolName"].as_str().unwrap();
            let buffers = state.get_mut("toolInputBuffers").unwrap().as_object_mut().unwrap();
            buffers.insert(tool_call_id.to_string(), json!({ "text": "", "toolName": tool_name }));
            let tools = state.get_mut("activeTools").unwrap().as_object_mut().unwrap();
            if tools.contains_key(tool_call_id) {
                tools[tool_call_id]["status"] = "streaming_input".into();
            } else {
                tools.insert(tool_call_id.to_string(), json!({
                    "name": tool_name,
                    "args": {},
                    "status": "streaming_input"
                }));
            }
            true
        }

        fn handle_tool_input_delta(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let delta = event["argsTextDelta"].as_str().unwrap_or("");
            let buffers = state.get_mut("toolInputBuffers").unwrap().as_object_mut().unwrap();
            if let Some(buf) = buffers.get_mut(tool_call_id) {
                let text = buf["text"].as_str().unwrap_or("");
                buf["text"] = format!("{}{}", text, delta).into();
            }
            true
        }

        fn handle_tool_input_end(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let buffers = state.get_mut("toolInputBuffers").unwrap().as_object_mut().unwrap();
            buffers.remove(tool_call_id);
            true
        }

        fn handle_tool_start(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let tools = state.get_mut("activeTools").unwrap().as_object_mut().unwrap();
            if tools.contains_key(tool_call_id) {
                tools[tool_call_id]["name"] = event["toolName"].clone();
                tools[tool_call_id]["args"] = event["args"].clone();
                tools[tool_call_id]["status"] = "running".into();
            } else {
                tools.insert(tool_call_id.to_string(), json!({
                    "name": event["toolName"],
                    "args": event["args"],
                    "status": "running"
                }));
            }
            true
        }

        fn handle_tool_update(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let tools = state.get_mut("activeTools").unwrap().as_object_mut().unwrap();
            if let Some(tool) = tools.get_mut(tool_call_id) {
                let partial = event.get("partialResult");
                if let Some(p) = partial {
                    if p.is_string() {
                        tool["partialResult"] = p.clone();
                    } else {
                        tool["partialResult"] = json!({"serialized": serde_json::to_string(p).unwrap_or_default()});
                    }
                }
            }
            true
        }

        fn handle_tool_end(&mut self, event: &Value) -> bool {
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let is_error = event["isError"].as_bool().unwrap_or(false);
            {
                let tools = self.state.get_mut("activeTools").unwrap().as_object_mut().unwrap();
                if let Some(tool) = tools.get_mut(tool_call_id) {
                    tool["status"] = if is_error { "error".into() } else { "completed".into() };
                    tool["result"] = event["result"].clone();
                    tool["isError"] = is_error.into();
                }
            }
            if !is_error {
                self.track_file_modification(event);
            }
            {
                let approvals = self.state.get_mut("pendingApprovals").unwrap().as_object_mut().unwrap();
                approvals.remove(tool_call_id);
            }
            true
        }

        fn track_file_modification(&mut self, event: &Value) {
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let tools = self.state.get("activeTools").cloned();
            if let Some(tools) = tools.and_then(|v| v.as_object().cloned()) {
                if let Some(tool) = tools.get(tool_call_id) {
                    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
                    let file_tools = ["string_replace_lsp", "write_file", "ast_smart_edit"];
                    if file_tools.contains(&name) {
                        if let Some(path) = tool.get("args").and_then(|a| a.get("path")).and_then(Value::as_str) {
                            let modified = self.state.get_mut("modifiedFiles").and_then(Value::as_object_mut).unwrap();
                            if modified.contains_key(path) {
                                let ops = modified[path].get_mut("operations").unwrap().as_array_mut().unwrap();
                                ops.push(tool["name"].clone());
                            } else {
                                modified.insert(path.to_string(), json!({
                                    "operations": [tool["name"]],
                                    "firstModified": null
                                }));
                            }
                        }
                    }
                }
            }
        }

        fn handle_shell_output(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let tools = state.get_mut("activeTools").and_then(Value::as_object_mut);
            if let Some(tools) = tools {
                if let Some(tool) = tools.get_mut(tool_call_id) {
                    let limit = 1048576;
                    let new_output = event["output"].as_str().unwrap_or("");
                    let existing = tool.get("shellOutput").and_then(Value::as_str).unwrap_or("");
                    let combined = if existing.len() + new_output.len() >= limit {
                        let mut result = existing.chars().take(limit - new_output.len()).collect::<String>();
                        result.push_str(new_output);
                        result
                    } else {
                        format!("{}{}", existing, new_output)
                    };
                    tool["shellOutput"] = combined.into();
                }
            }
            true
        }

        fn handle_tool_approval_required(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let approvals = state.get_mut("pendingApprovals").unwrap().as_object_mut().unwrap();
            approvals.insert(tool_call_id.to_string(), json!({
                "toolCallId": event["toolCallId"],
                "toolName": event["toolName"],
                "args": event["args"],
                "threadId": event["threadId"]
            }));
            true
        }

        fn handle_tool_suspended(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let suspensions = state.get_mut("pendingSuspensions").unwrap().as_object_mut().unwrap();
            let key = if event["resourceId"].is_string() && event["threadId"].is_string() && event["runId"].is_string() {
                format!("{}:{}:{}:{}",
                    event["resourceId"], event["threadId"], event["runId"], event["toolCallId"])
            } else {
                event["toolCallId"].as_str().unwrap().to_string()
            };
            suspensions.insert(key, json!({
                "toolCallId": event["toolCallId"],
                "toolName": event["toolName"],
                "args": event["args"],
                "suspendPayload": event["suspendPayload"],
                "resumeSchema": event["resumeSchema"],
                "resourceId": event["resourceId"],
                "threadId": event["threadId"],
                "runId": event["runId"]
            }));
            true
        }

        fn handle_tool_suspension_cancelled(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let suspensions = state.get_mut("pendingSuspensions").unwrap().as_object_mut().unwrap();
            if event["resourceId"].is_string() && event["threadId"].is_string() && event["runId"].is_string() {
                let key = format!("{}:{}:{}:{}",
                    event["resourceId"], event["threadId"], event["runId"], event["toolCallId"]);
                suspensions.remove(&key);
            } else {
                suspensions.remove(event["toolCallId"].as_str().unwrap());
            }
            true
        }

        fn handle_subagent_start(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let subagents = state.get_mut("activeSubagents").unwrap().as_object_mut().unwrap();
            subagents.insert(tool_call_id.to_string(), json!({
                "agentType": event["agentType"],
                "task": event["task"],
                "modelId": event["modelId"],
                "forked": event["forked"],
                "toolCalls": [],
                "textDelta": "",
                "status": "running",
                "startedAt": null
            }));
            true
        }

        fn handle_subagent_text_delta(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let subagents = state.get_mut("activeSubagents").and_then(Value::as_object_mut);
            if let Some(subagents) = subagents {
                if let Some(sub) = subagents.get_mut(tool_call_id) {
                    let existing = sub["textDelta"].as_str().unwrap_or("");
                    let delta = event["textDelta"].as_str().unwrap_or("");
                    sub["textDelta"] = format!("{}{}", existing, delta).into();
                }
            }
            true
        }

        fn handle_subagent_tool_start(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let subagents = state.get_mut("activeSubagents").and_then(Value::as_object_mut);
            if let Some(subagents) = subagents {
                if let Some(sub) = subagents.get_mut(tool_call_id) {
                    let calls = sub.get_mut("toolCalls").unwrap().as_array_mut().unwrap();
                    calls.push(json!({ "name": event["subToolName"], "isError": false }));
                }
            }
            true
        }

        fn handle_subagent_tool_end(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let subagents = state.get_mut("activeSubagents").and_then(Value::as_object_mut);
            if let Some(subagents) = subagents {
                if let Some(sub) = subagents.get_mut(tool_call_id) {
                    let calls = sub.get_mut("toolCalls").unwrap().as_array_mut().unwrap();
                    let name = event["subToolName"].as_str().unwrap();
                    let is_error = event["isError"].as_bool().unwrap_or(false);
                    for call in calls {
                        if call["name"] == name && !call["isError"].as_bool().unwrap_or(false) {
                            call["isError"] = is_error.into();
                            break;
                        }
                    }
                }
            }
            true
        }

        fn handle_subagent_end(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let tool_call_id = event["toolCallId"].as_str().unwrap();
            let subagents = state.get_mut("activeSubagents").and_then(Value::as_object_mut);
            if let Some(subagents) = subagents {
                if let Some(sub) = subagents.get_mut(tool_call_id) {
                    let is_error = event["isError"].as_bool().unwrap_or(false);
                    sub["status"] = if is_error { "error".into() } else { "completed".into() };
                    sub["durationMs"] = event["durationMs"].clone();
                    sub["result"] = event["result"].clone();
                }
            }
            true
        }

        fn handle_om_status(&mut self, event: &Value) -> bool {
            let state = &mut self.state;
            let windows = event["windows"].as_object().unwrap();
            let active = windows["active"].as_object().unwrap();
            let messages = active["messages"].as_object().unwrap();
            let observations = active["observations"].as_object().unwrap();
            let buffered = event["windows"]["buffered"].clone();

            state["omProgress"]["status"] = "idle".into();
            state["omProgress"]["pendingTokens"] = messages["tokens"].clone();
            state["omProgress"]["threshold"] = messages["threshold"].clone();
            let pending = messages["tokens"].as_f64().unwrap_or(0.0);
            let threshold = messages["threshold"].as_f64().unwrap_or(1.0);
            state["omProgress"]["thresholdPercent"] = if threshold > 0.0 { (pending / threshold * 100.0).into() } else { 0.into() };
            state["omProgress"]["observationTokens"] = observations["tokens"].clone();
            state["omProgress"]["reflectionThreshold"] = observations["threshold"].clone();
            let obs_tokens = observations["tokens"].as_f64().unwrap_or(0.0);
            let obs_threshold = observations["threshold"].as_f64().unwrap_or(1.0);
            state["omProgress"]["reflectionThresholdPercent"] = if obs_threshold > 0.0 { (obs_tokens / obs_threshold * 100.0).into() } else { 0.into() };
            state["omProgress"]["buffered"] = buffered.clone();
            state["omProgress"]["generationCount"] = event["generationCount"].clone();
            state["omProgress"]["stepNumber"] = event["stepNumber"].clone();

            let obs_status = buffered["observations"]["status"].as_str().unwrap_or("idle");
            state["bufferingMessages"] = (obs_status == "running").into();
            let ref_status = buffered["reflection"]["status"].as_str().unwrap_or("idle");
            state["bufferingObservations"] = (ref_status == "running").into();

            self.last_om_status = Some(event.clone());
            true
        }

        fn handle_om_observation_start(&mut self, event: &Value) -> bool {
            self.state["omProgress"]["status"] = "observing".into();
            self.state["omProgress"]["cycleId"] = event["cycleId"].clone();
            self.state["omProgress"]["startTime"] = json!(null);
            true
        }

        fn handle_om_observation_end(&mut self, event: &Value) -> bool {
            self.state["omProgress"]["status"] = "idle".into();
            self.state["omProgress"]["cycleId"] = json!(null);
            self.state["omProgress"]["startTime"] = json!(null);
            self.state["omProgress"]["observationTokens"] = event["observationTokens"].clone();
            self.state["omProgress"]["pendingTokens"] = 0.into();
            self.state["omProgress"]["thresholdPercent"] = 0.into();
            true
        }

        fn handle_om_observation_failed(&mut self) -> bool {
            self.state["omProgress"]["status"] = "idle".into();
            self.state["omProgress"]["cycleId"] = json!(null);
            self.state["omProgress"]["startTime"] = json!(null);
            true
        }

        fn handle_om_reflection_start(&mut self, event: &Value) -> bool {
            self.state["omProgress"]["status"] = "reflecting".into();
            self.state["omProgress"]["cycleId"] = event["cycleId"].clone();
            self.state["omProgress"]["startTime"] = json!(null);
            self.state["omProgress"]["preReflectionTokens"] = self.state["omProgress"]["observationTokens"].clone();
            self.state["omProgress"]["observationTokens"] = event["tokensToReflect"].clone();
            let tokens = event["tokensToReflect"].as_f64().unwrap_or(0.0);
            let threshold = self.state["omProgress"]["reflectionThreshold"].as_f64().unwrap_or(1.0);
            self.state["omProgress"]["reflectionThresholdPercent"] = if threshold > 0.0 { (tokens / threshold * 100.0).into() } else { 0.into() };
            true
        }

        fn handle_om_reflection_end(&mut self, event: &Value) -> bool {
            self.state["omProgress"]["status"] = "idle".into();
            self.state["omProgress"]["cycleId"] = json!(null);
            self.state["omProgress"]["startTime"] = json!(null);
            self.state["omProgress"]["observationTokens"] = event["compressedTokens"].clone();
            let tokens = event["compressedTokens"].as_f64().unwrap_or(0.0);
            let threshold = self.state["omProgress"]["reflectionThreshold"].as_f64().unwrap_or(1.0);
            self.state["omProgress"]["reflectionThresholdPercent"] = if threshold > 0.0 { (tokens / threshold * 100.0).into() } else { 0.into() };
            true
        }

        fn handle_om_reflection_failed(&mut self) -> bool {
            self.state["omProgress"]["status"] = "idle".into();
            self.state["omProgress"]["cycleId"] = json!(null);
            self.state["omProgress"]["startTime"] = json!(null);
            true
        }

        fn handle_om_buffering(&mut self, event: &Value, started: bool) -> bool {
            let op_type = event["operationType"].as_str().unwrap_or("");
            if op_type == "observation" {
                self.state["bufferingMessages"] = started.into();
            } else {
                self.state["bufferingObservations"] = started.into();
            }
            true
        }

        fn handle_usage_update(&mut self, event: &Value) -> bool {
            if let Some(usage) = event.get("usage") {
                self.state["tokenUsage"] = usage.clone();
            }
            if let Some(total) = event.get("total") {
                self.token_total = total.clone();
            }
            true
        }

        fn handle_task_updated(&mut self, event: &Value) -> bool {
            self.state["previousTasks"] = self.state["tasks"].clone();
            self.state["tasks"] = event["tasks"].clone();
            true
        }

        fn handle_follow_up_queued(&mut self, event: &Value) -> bool {
            self.state["queuedFollowUps"] = event["count"].clone();
            true
        }

        fn handle_thread_changed(&mut self) -> bool {
            self.reset_thread();
            true
        }

        fn handle_thread_created(&mut self) -> bool {
            self.reset_thread();
            self.state["tokenUsage"] = empty_usage();
            true
        }

        fn handle_state_changed(&mut self, event: &Value) -> bool {
            let keys = event.get("changedKeys").and_then(Value::as_array).unwrap();
            for key in keys {
                let key_str = key.as_str().unwrap_or("");
                if key_str == "observationThreshold" {
                    let value = event["state"]["observationThreshold"].as_f64().unwrap_or(0.0);
                    self.state["omProgress"]["threshold"] = value.into();
                    let pending = self.state["omProgress"]["pendingTokens"].as_f64().unwrap_or(0.0);
                    self.state["omProgress"]["thresholdPercent"] = if value > 0.0 { (pending / value * 100.0).into() } else { 0.into() };
                }
                if key_str == "reflectionThreshold" {
                    let value = event["state"]["reflectionThreshold"].as_f64().unwrap_or(0.0);
                    self.state["omProgress"]["reflectionThreshold"] = value.into();
                    let obs = self.state["omProgress"]["observationTokens"].as_f64().unwrap_or(0.0);
                    self.state["omProgress"]["reflectionThresholdPercent"] = if value > 0.0 { (obs / value * 100.0).into() } else { 0.into() };
                }
            }
            true
        }

        fn reset_thread(&mut self) {
            self.state["isRunning"] = false.into();
            self.state["activeTools"] = json!({});
            self.state["toolInputBuffers"] = json!({});
            self.state["pendingApprovals"] = json!({});
            self.state["pendingSuspensions"] = json!({});
            self.state["activeSubagents"] = json!({});
            self.state["currentMessage"] = json!(null);
            self.state["queuedFollowUps"] = 0.into();
            self.state["modifiedFiles"] = json!({});
            self.state["tasks"] = json!([]);
            self.state["previousTasks"] = json!([]);
            self.state["omProgress"] = default_om_progress();
            self.state["bufferingMessages"] = false.into();
            self.state["bufferingObservations"] = false.into();
        }
    }

    pub fn default_display_state() -> Value {
        json!({
            "isRunning": false,
            "currentMessage": null,
            "queuedFollowUps": 0,
            "tokenUsage": empty_usage(),
            "activeTools": {},
            "toolInputBuffers": {},
            "pendingApprovals": {},
            "pendingSuspensions": {},
            "activeSubagents": {},
            "omProgress": default_om_progress(),
            "bufferingMessages": false,
            "bufferingObservations": false,
            "modifiedFiles": {},
            "tasks": [],
            "previousTasks": []
        })
    }

    fn empty_usage() -> Value {
        json!({
            "promptTokens": 0,
            "completionTokens": 0,
            "totalTokens": 0,
            "cachedInputTokens": 0,
            "cacheCreationInputTokens": 0
        })
    }

    fn default_om_progress() -> Value {
        json!({
            "status": "idle",
            "pendingTokens": 0,
            "threshold": 30000,
            "thresholdPercent": 0,
            "observationTokens": 0,
            "reflectionThreshold": 40000,
            "reflectionThresholdPercent": 0,
            "buffered": {
                "observations": {
                    "status": "idle",
                    "chunks": 0,
                    "messageTokens": 0,
                    "projectedMessageRemoval": 0,
                    "observationTokens": 0
                },
                "reflection": {
                    "status": "idle",
                    "inputObservationTokens": 0,
                    "observationTokens": 0
                }
            },
            "generationCount": 0,
            "stepNumber": 0,
            "preReflectionTokens": 0
        })
    }
}

use reducer::{LiveDisplayReducer, default_display_state};

#[test]
fn initial_full_event_emits_idle_display_state() {
    let initial = default_display_state();
    let mut reducer = LiveDisplayReducer::new(initial.clone(), json!({"totalTokens": 0}));
    let event = reducer.full_event();
    assert_eq!(event["type"], "display_state_changed");
    assert_eq!(event["displayState"]["isRunning"], false);
    assert_eq!(event["displayState"]["currentMessage"], json!(null));
}

#[test]
fn agent_start_sets_running_and_clears_message() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    let changed = reducer.apply(&json!({"type": "agent_start"}));
    assert!(changed);
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], true);
    assert_eq!(event["displayState"]["currentMessage"], json!(null));
}

#[test]
fn message_streaming_accumulates_text_deltas() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    let msg = json!({
        "id": "msg-1",
        "role": "assistant",
        "content": {"format": 2, "parts": [{"type": "text", "text": ""}]}
    });
    reducer.apply(&json!({"type": "message_start", "message": msg}));
    reducer.apply(&json!({
        "type": "message_update",
        "id": "msg-1",
        "event": {"type": "text-delta", "delta": "Hello "}
    }));
    reducer.apply(&json!({
        "type": "message_update",
        "id": "msg-1",
        "event": {"type": "text-delta", "delta": "world"}
    }));
    let event = reducer.full_event();
    let parts = event["displayState"]["currentMessage"]["content"]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["text"], "Hello world");
}

#[test]
fn tool_lifecycle_tracks_state_transitions() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "tool_input_start",
        "toolCallId": "call-1",
        "toolName": "write_file"
    }));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["activeTools"]["call-1"]["status"], "streaming_input");
    reducer.apply(&json!({
        "type": "tool_input_delta",
        "toolCallId": "call-1",
        "argsTextDelta": "{\"path\": \"test.txt\"}"
    }));
    reducer.apply(&json!({
        "type": "tool_input_end",
        "toolCallId": "call-1"
    }));
    reducer.apply(&json!({
        "type": "tool_start",
        "toolCallId": "call-1",
        "toolName": "write_file",
        "args": {"path": "test.txt"}
    }));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["activeTools"]["call-1"]["status"], "running");
    reducer.apply(&json!({
        "type": "tool_end",
        "toolCallId": "call-1",
        "result": "written",
        "isError": false
    }));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["activeTools"]["call-1"]["status"], "completed");
    assert!(event["displayState"]["modifiedFiles"].is_object());
    assert!(event["displayState"]["modifiedFiles"]["test.txt"].is_object());
}

#[test]
fn om_status_updates_progress_state() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    let om_event = json!({
        "type": "om_status",
        "windows": {
            "active": {
                "messages": {"tokens": 15000, "threshold": 30000},
                "observations": {"tokens": 0, "threshold": 40000}
            },
            "buffered": {
                "observations": {"status": "idle", "chunks": 0},
                "reflection": {"status": "idle", "inputObservationTokens": 0}
            }
        },
        "generationCount": 0,
        "stepNumber": 0
    });
    reducer.apply(&om_event);
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["omProgress"]["pendingTokens"], 15000);
    assert_eq!(event["displayState"]["omProgress"]["thresholdPercent"], 50.0);
    let reconnect = reducer.lean_reconnect_events();
    assert!(reconnect.iter().any(|e| e["type"] == "om_status"));
}

#[test]
fn lean_reconnect_includes_active_message_and_usage() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 500})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    let msg = json!({
        "id": "msg-2",
        "role": "assistant",
        "content": {"format": 2, "parts": [{"type": "text", "text": ""}]}
    });
    reducer.apply(&json!({"type": "message_start", "message": msg}));
    reducer.apply(&json!({
        "type": "message_update",
        "id": "msg-2",
        "event": {"type": "text-delta", "delta": "partial"}
    }));
    let reconnect = reducer.lean_reconnect_events();
    assert_eq!(reconnect[0]["type"], "message_start");
    assert_eq!(reconnect[0]["message"]["id"], "msg-2");
    assert_eq!(reconnect[1]["type"], "usage_update");
    assert_eq!(reconnect[1]["total"]["totalTokens"], 500);
}

#[test]
fn cold_full_display_has_zero_usage() {
    let initial = default_display_state();
    let mut reducer = LiveDisplayReducer::new(initial, json!({"totalTokens": 1234}));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["tokenUsage"]["totalTokens"], 0);
    assert_eq!(*reducer.token_total(), json!({"totalTokens": 1234}));
}

#[test]
fn agent_end_clears_running_and_marks_incomplete_tools_error() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "tool_start",
        "toolCallId": "call-1",
        "toolName": "read_file",
        "args": {}
    }));
    reducer.apply(&json!({"type": "agent_end", "reason": "complete"}));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], false);
    assert_eq!(event["displayState"]["activeTools"]["call-1"]["status"], "error");
}

#[test]
fn thread_changed_resets_thread_scoped_state() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 100})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "tool_start",
        "toolCallId": "call-1",
        "toolName": "read_file",
        "args": {}
    }));
    reducer.apply(&json!({"type": "thread_changed"}));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], false);
    assert!(event["displayState"]["activeTools"].is_object());
    assert_eq!(event["displayState"]["activeTools"].as_object().unwrap().len(), 0);
}

#[test]
fn subagent_lifecycle_tracks_status() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "subagent_start",
        "toolCallId": "sub-1",
        "agentType": "coder",
        "task": "write code",
        "modelId": "claude",
        "forked": false
    }));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["activeSubagents"]["sub-1"]["status"], "running");
    reducer.apply(&json!({
        "type": "subagent_text_delta",
        "toolCallId": "sub-1",
        "textDelta": "working..."
    }));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["activeSubagents"]["sub-1"]["textDelta"].as_str(), Some("working..."));
    reducer.apply(&json!({
        "type": "subagent_end",
        "toolCallId": "sub-1",
        "isError": false,
        "durationMs": 1000,
        "result": "done"
    }));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["activeSubagents"]["sub-1"]["status"], "completed");
}
