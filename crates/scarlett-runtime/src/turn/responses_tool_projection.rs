use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::responses_tool_loop::{Step, Steps, ToolCall};
use crate::turn::responses_wire::{output_text, output_text_item};

pub struct Context<'a> {
    pub model_id: &'a str,
    pub user_text: &'a str,
    pub created_at: &'a str,
    pub timestamp: i64,
    pub run_id: &'a str,
    pub message_id: &'a str,
    pub estimate: Option<fn(&Value) -> Value>,
}

fn response_id(value: &Value) -> &str {
    match value.get("id").and_then(Value::as_str) {
        Some(id) => id,
        None => "",
    }
}

fn token_count(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_u64) {
        Some(count) => count,
        None => 0,
    }
}

fn usage_of(response: &Value) -> Value {
    let usage = response.get("usage");
    let field = |key: &str| usage.and_then(|usage| usage.get(key));
    let input = token_count(field("input_tokens"));
    let output = token_count(field("output_tokens"));
    let total = token_count(field("total_tokens"));
    let cached =
        token_count(field("input_tokens_details").and_then(|details| details.get("cached_tokens")));
    let reasoning = token_count(
        field("output_tokens_details").and_then(|details| details.get("reasoning_tokens")),
    );
    json!({
        "cachedInputTokens": cached,
        "inputTokens": input,
        "outputTokens": output,
        "raw": {
            "inputTokens": {
                "cacheRead": cached,
                "noCache": input.saturating_sub(cached),
                "total": input,
            },
            "outputTokens": {
                "reasoning": reasoning,
                "text": output.saturating_sub(reasoning),
                "total": output,
            },
            "raw": usage,
        },
        "reasoningTokens": reasoning,
        "totalTokens": total,
    })
}

fn merge_into(target: &mut serde_json::Map<String, Value>, updates: &mut Value) {
    if let Some(updates) = updates.as_object_mut() {
        target.append(updates);
    }
}

fn sum_usage(usages: &[Value]) -> Value {
    let sum = |key: &str| -> u64 { usages.iter().map(|usage| token_count(usage.get(key))).sum() };
    let mut total = match usages.first() {
        Some(first) => first.clone(),
        None => Value::Null,
    };
    if !total.is_object() {
        return total;
    }
    let cached = sum("cachedInputTokens");
    let input = sum("inputTokens");
    let output = sum("outputTokens");
    let reasoning = sum("reasoningTokens");
    let mut fields = json!({
        "cachedInputTokens": cached,
        "inputTokens": input,
        "outputTokens": output,
        "reasoningTokens": reasoning,
        "totalTokens": sum("totalTokens"),
    });
    if let Some(target) = total.as_object_mut() {
        merge_into(target, &mut fields);
    }
    let mut raw_input = json!({
        "cacheRead": cached,
        "noCache": input.saturating_sub(cached),
        "total": input,
    });
    if let Some(target) = total
        .pointer_mut("/raw/inputTokens")
        .and_then(Value::as_object_mut)
    {
        merge_into(target, &mut raw_input);
    }
    let mut raw_output = json!({
        "reasoning": reasoning,
        "text": output.saturating_sub(reasoning),
        "total": output,
    });
    if let Some(target) = total
        .pointer_mut("/raw/outputTokens")
        .and_then(Value::as_object_mut)
    {
        merge_into(target, &mut raw_output);
    }
    total
}

fn call_output(call: &ToolCall) -> Value {
    match &call.result {
        Err(error) => json!({"type": "error-text", "value": error}),
        Ok(value) => json!({"type": "json", "value": value}),
    }
}

fn call_and_result(
    call: &ToolCall,
    metadata: Option<&Value>,
    input: Option<&Value>,
) -> (Value, Value) {
    let call_part = json!({
        "input": input,
        "providerOptions": metadata,
        "toolCallId": call.call_id,
        "toolName": call.name,
        "type": "tool-call",
    });
    let result_part = json!({
        "input": input,
        "toolCallId": call.call_id,
        "toolName": call.name,
        "type": "tool-result",
        "output": call_output(call),
    });
    (call_part, result_part)
}

fn db_part(
    call: &ToolCall,
    created_at: &str,
    estimate: Option<fn(&Value) -> Value>,
) -> Result<Value, FactoryError> {
    let (input, raw) = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(input) => (input, None),
        Err(_) if call.result.is_err() => (Value::Null, Some(call.arguments.as_str())),
        Err(_) => return Err(FactoryError::new("tool call arguments are not JSON")),
    };
    let mut invocation = json!({
        "args": input,
        "toolCallId": call.call_id,
        "toolName": call.name,
    });
    match &call.result {
        Err(error) => {
            invocation["errorText"] = json!(error);
            invocation["state"] = json!("output-error");
            if let Some(raw) = raw {
                invocation["rawArgs"] = json!(raw);
            }
        }
        Ok(value) => {
            invocation["result"] = value.clone();
            invocation["state"] = json!("result");
        }
    }
    let provider_metadata = match estimate {
        Some(estimate) => json!({
            "openai": {"itemId": call.item_id},
            "scarlett": estimate(&invocation),
        }),
        None => json!({"openai": {"itemId": call.item_id}}),
    };
    Ok(json!({
        "createdAt": created_at,
        "providerMetadata": provider_metadata,
        "toolInvocation": invocation,
        "type": "tool-invocation",
        "updatedAt": created_at,
    }))
}

fn ui_part(call: &ToolCall, db: &Value) -> Value {
    let metadata = db.get("providerMetadata");
    let invocation = db.get("toolInvocation");
    let input = invocation.and_then(|invocation| invocation.get("args"));
    match &call.result {
        Err(error) => {
            let mut part = json!({
                "callProviderMetadata": metadata,
                "input": input,
                "toolCallId": call.call_id,
                "type": format!("tool-{}", call.name),
                "errorText": error,
                "state": "output-error",
            });
            if let Some(raw) = invocation.and_then(|invocation| invocation.get("rawArgs")) {
                part["rawInput"] = raw.clone();
            }
            part
        }
        Ok(_) => json!({
            "callProviderMetadata": metadata,
            "input": input,
            "toolCallId": call.call_id,
            "type": format!("tool-{}", call.name),
            "output": invocation.and_then(|invocation| invocation.get("result")),
            "state": "output-available",
        }),
    }
}

type AssistantParts = (Vec<Value>, Vec<Value>, Vec<usize>, Vec<usize>, Vec<usize>);

fn assistant_parts(steps: &Steps, ctx: &Context<'_>) -> Result<AssistantParts, FactoryError> {
    let mut db = Vec::new();
    let mut ui = Vec::new();
    let mut starts = Vec::with_capacity(steps.count());
    let mut call_ends = Vec::with_capacity(steps.count());
    let mut ends = Vec::with_capacity(steps.count());
    for (index, step) in steps.iter().enumerate() {
        if index > 0 {
            db.push(step_start(ctx));
            ui.push(step_start(ctx));
        }
        starts.push(ui.len());
        for call in &step.calls {
            let part = db_part(call, ctx.created_at, ctx.estimate)?;
            ui.push(ui_part(call, &part));
            db.push(part);
        }
        call_ends.push(ui.len());
        if let Some((text, id)) = output_text_item(&step.response) {
            db.push(json!({"type":"text","text":text,"createdAt":ctx.timestamp,"providerMetadata":{"openai":{"itemId":id}}}));
            ui.push(json!({"type":"text","text":text,"providerMetadata":{"openai":{"itemId":id},"scarlett":{"createdAt":ctx.timestamp}}}));
        }
        ends.push(ui.len());
    }
    Ok((db, ui, starts, call_ends, ends))
}

fn step_start(ctx: &Context<'_>) -> Value {
    let mut start = json!({"createdAt":ctx.created_at, "type":"step-start"});
    if ctx.estimate.is_some()
        && let Some(fields) = start.as_object_mut()
    {
        fields.insert(
            "model".to_owned(),
            Value::from(format!("openai/{}", ctx.model_id)),
        );
    }
    start
}

fn model_metadata(ctx: &Context<'_>) -> Value {
    json!({"modelId": ctx.model_id, "modelProvider": "openai", "modelVersion": "v2"})
}

fn ui_message(ctx: &Context<'_>, parts: &[Value]) -> Value {
    json!({
        "id": ctx.message_id,
        "metadata": {"createdAt": ctx.timestamp, "modelId": ctx.model_id, "provider": "openai"},
        "parts": parts,
        "role": "assistant",
    })
}

fn db_message(ctx: &Context<'_>, parts: &[Value]) -> Value {
    let invocations: Vec<_> = parts
        .iter()
        .filter_map(|part| part.get("toolInvocation"))
        .filter(|call| matches!(call.get("state"), Some(Value::String(state)) if state == "result"))
        .collect();
    let mut content = json!({
        "format": 2,
        "metadata": {"modelId": ctx.model_id, "provider": "openai"},
        "parts": parts,
    });
    if let Some(fields) = content.as_object_mut() {
        if !invocations.is_empty() {
            fields.insert("toolInvocations".to_owned(), json!(invocations));
        }
        if let Some(text) = parts.last().and_then(|part| part.get("text")) {
            fields.insert("content".to_owned(), text.clone());
        }
    }
    json!({
        "content": content,
        "createdAt": ctx.created_at,
        "id": ctx.message_id,
        "role": "assistant",
    })
}

struct StepSink<'a> {
    content: Vec<Value>,
    calls_json: Vec<Value>,
    results_json: Vec<Value>,
    messages: &'a mut Vec<Value>,
}

fn push_tool_call(sink: &mut StepSink<'_>, call: &ToolCall, part: &Value, run_id: &str) {
    let metadata = part.get("callProviderMetadata");
    let input = part.get("input");
    let (call_part, mut result_part) = call_and_result(call, metadata, input);
    sink.messages
        .push(json!({"content":[call_part],"role":"assistant"}));
    sink.content.push(call_part);
    sink.content.push(result_part.clone());
    let options = match metadata {
        Some(value) => value.clone(),
        None => Value::Null,
    };
    if let Some(fields) = result_part.as_object_mut() {
        fields.insert("providerOptions".to_owned(), options);
    }
    sink.messages
        .push(json!({"content":[result_part],"role":"tool"}));
    let call_event = json!({
        "from": "AGENT",
        "payload": {
            "args": input,
            "providerMetadata": {"openai": {"itemId": call.item_id}},
            "toolCallId": call.call_id,
            "toolName": call.name,
        },
        "runId": run_id,
        "type": "tool-call",
    });
    if let Ok(result) = &call.result {
        let mut event = call_event.clone();
        if let Some(kind) = event.get_mut("type") {
            *kind = Value::from("tool-result");
        }
        if let Some(payload) = event.get_mut("payload").and_then(Value::as_object_mut) {
            payload.insert("result".to_owned(), result.clone());
        }
        sink.results_json.push(event);
    }
    sink.calls_json.push(call_event);
}

fn push_text_part(sink: &mut StepSink<'_>, text: &str, ui_prefix: &[Value]) {
    let part = match ui_prefix.last() {
        Some(part) => part,
        None => return,
    };
    let meta = part.get("providerMetadata");
    let part = json!({"type":"text","text":text,"providerOptions":meta});
    sink.messages
        .push(json!({"role":"assistant","content":[part]}));
    sink.content.push(part);
}

fn step_value(
    index: usize,
    step: &Step,
    ctx: &Context<'_>,
    db_message: &Value,
    ui_parts: &[Value],
    ui_prefix: &[Value],
    messages: &mut Vec<Value>,
) -> (Value, Value) {
    let mut sink = StepSink {
        content: Vec::with_capacity(step.calls.len() * 2),
        calls_json: Vec::with_capacity(step.calls.len()),
        results_json: Vec::with_capacity(step.calls.len()),
        messages,
    };
    for (call, part) in step.calls.iter().zip(ui_parts) {
        push_tool_call(&mut sink, call, part, ctx.run_id);
    }
    let text = output_text(&step.response);
    if let Some(text) = text {
        push_text_part(&mut sink, text, ui_prefix);
    }
    let StepSink {
        content,
        calls_json,
        results_json,
        messages,
    } = sink;
    let usage = usage_of(&step.response);
    let step_response = json!({
        "body": step.response,
        "dbMessages": [db_message],
        "headers": step.headers,
        "id": response_id(&step.response),
        "messages": messages,
        "modelId": ctx.model_id,
        "modelMetadata": model_metadata(ctx),
        "timestamp": ctx.created_at,
        "uiMessages": [ui_message(ctx, ui_prefix)],
    });
    let value = json!({
        "content": content,
        "dynamicToolCalls": [],
        "dynamicToolResults": [],
        "files": [],
        "finishReason": if step.calls.is_empty() {"stop"} else {"tool-calls"},
        "providerMetadata": {"openai": {"responseId": response_id(&step.response)}},
        "reasoning": [],
        "reasoningText": "",
        "request": {"body": step.request_body},
        "response": step_response,
        "sources": [],
        "staticToolCalls": [],
        "staticToolResults": [],
        "stepType": if index == 0 { "initial" } else { "tool-result" },
        "text": match text { Some(text) => text, None => "" },
        "toolCalls": calls_json,
        "toolResults": results_json,
        "usage": usage,
        "warnings": [],
    });
    (value, usage)
}

pub fn project(steps: &Steps, ctx: &Context<'_>) -> Result<Value, FactoryError> {
    let (db_all, ui_all, ui_starts, ui_call_ends, ui_ends) = assistant_parts(steps, ctx)?;

    let assistant = db_message(ctx, &db_all);
    let mut step_values = Vec::with_capacity(steps.count());
    let mut usages = Vec::with_capacity(steps.count());
    let mut tool_calls = Vec::new();
    let mut tool_results = Vec::new();
    let mut messages = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let start = match ui_starts.get(index) {
            Some(start) => *start,
            None => return Err(FactoryError::new("missing tool response start")),
        };
        let call_end = match ui_call_ends.get(index) {
            Some(end) => *end,
            None => return Err(FactoryError::new("missing tool response end")),
        };
        let end = match ui_ends.get(index) {
            Some(end) => *end,
            None => return Err(FactoryError::new("missing tool response end")),
        };
        let (parts, prefix) = match (ui_all.get(start..call_end), ui_all.get(..end)) {
            (Some(parts), Some(prefix)) => (parts, prefix),
            _ => {
                return Err(FactoryError::new(
                    "tool response part range is out of bounds",
                ));
            }
        };
        let (value, usage) = step_value(index, step, ctx, &assistant, parts, prefix, &mut messages);
        match value.get("toolCalls").and_then(Value::as_array) {
            Some(calls) => tool_calls.extend(calls.iter().cloned()),
            None => {}
        }
        match value.get("toolResults").and_then(Value::as_array) {
            Some(results) => tool_results.extend(results.iter().cloned()),
            None => {}
        }
        usages.push(usage);
        step_values.push(value);
    }
    let total_usage = sum_usage(&usages);

    let last = step_values
        .last()
        .ok_or_else(|| FactoryError::new("missing tool response"))?;
    let user = json!({
        "content": {
            "content": ctx.user_text,
            "format": 2,
            "parts": [{"createdAt": ctx.created_at, "text": ctx.user_text, "type": "text"}],
        },
        "createdAt": ctx.created_at,
        "id": ctx.message_id,
        "role": "user",
    });

    Ok(json!({
        "files": [],
        "finishReason": last.get("finishReason"),
        "messages": [user, assistant],
        "providerMetadata": last.get("providerMetadata"),
        "reasoning": [],
        "rememberedMessages": [],
        "request": last.get("request"),
        "response": last.get("response"),
        "runId": ctx.run_id,
        "sources": [],
        "steps": step_values,
        "text": last.get("text"),
        "toolCalls": tool_calls,
        "toolResults": tool_results,
        "totalUsage": total_usage,
        "usage": total_usage,
        "usedFallbackValue": false,
        "warnings": [],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(calls: Vec<ToolCall>) -> Step {
        Step {
            request_body: json!({"model": "gpt-4o-mini", "input": []}),
            headers: json!({}),
            response: json!({"id": "resp", "usage": {"input_tokens": 4, "output_tokens": 2, "total_tokens": 6}}),
            calls,
        }
    }

    fn call(name: &str) -> ToolCall {
        ToolCall {
            item_id: "fc_1".to_owned(),
            call_id: "call_1".to_owned(),
            name: name.to_owned(),
            arguments: "{\"input\":\"x\"}".to_owned(),
            result: Err("not found".to_owned()),
        }
    }

    fn successful_call(name: &str, output: Value) -> ToolCall {
        ToolCall {
            result: Ok(output),
            ..call(name)
        }
    }

    fn with_ctx<T>(f: impl FnOnce(&Context<'_>) -> T) -> T {
        f(&Context {
            model_id: "gpt-4o-mini",
            user_text: "[tool:ghost]",
            created_at: "2026-01-01T00:00:00.000Z",
            timestamp: 1,
            run_id: "run",
            message_id: "msg",
            estimate: None,
        })
    }

    #[test]
    fn step_start_omits_model_without_an_estimate() {
        let start = with_ctx(|ctx| step_start(ctx));
        assert_eq!(
            start,
            json!({"createdAt":"2026-01-01T00:00:00.000Z","type":"step-start"})
        );
    }

    #[test]
    fn db_message_omits_tool_invocations_without_a_result() {
        let parts = json!([
            {"type":"reasoning"},
            {"toolInvocation":{"state":"output-error","toolCallId":"call_1"}},
        ]);
        let message = with_ctx(|ctx| db_message(ctx, parts.as_array().unwrap()));
        assert_eq!(
            message,
            json!({
                "content": {
                    "format": 2,
                    "metadata": {"modelId":"gpt-4o-mini","provider":"openai"},
                    "parts": parts,
                },
                "createdAt": "2026-01-01T00:00:00.000Z",
                "id": "msg",
                "role": "assistant",
            })
        );
    }

    #[test]
    fn db_message_omits_content_without_text() {
        let parts = json!([
            {"toolInvocation":{"state":"result","toolCallId":"call_1","result":"ok"}},
        ]);
        let message = with_ctx(|ctx| db_message(ctx, parts.as_array().unwrap()));
        assert_eq!(
            message,
            json!({
                "content": {
                    "format": 2,
                    "metadata": {"modelId":"gpt-4o-mini","provider":"openai"},
                    "parts": parts,
                    "toolInvocations": [
                        {"state":"result","toolCallId":"call_1","result":"ok"},
                    ],
                },
                "createdAt": "2026-01-01T00:00:00.000Z",
                "id": "msg",
                "role": "assistant",
            })
        );
    }

    #[test]
    fn text_metadata_uses_the_message_after_reasoning() -> Result<(), FactoryError> {
        let mut reply = step(vec![]);
        reply.response["output"] = json!([
            {"type":"reasoning","id":"rs_1"},
            {"type":"message","id":"msg_2","content":[{"type":"output_text","text":"done"}]}
        ]);
        let body = with_ctx(|ctx| project(&Steps::new(reply, vec![]), ctx))?;
        let response = &body["response"];
        for part in [
            &response["dbMessages"][0]["content"]["parts"][0],
            &response["uiMessages"][0]["parts"][0],
        ] {
            assert_eq!(part["text"], "done");
            assert_eq!(part["providerMetadata"]["openai"]["itemId"], "msg_2");
        }
        Ok(())
    }

    #[test]
    fn ui_prefix_per_step_is_joined_by_step_start() -> Result<(), FactoryError> {
        let steps = Steps::new(step(vec![call("a")]), vec![step(vec![call("b")])]);
        let body = with_ctx(|ctx| project(&steps, ctx))?;
        let parts = body["response"]["uiMessages"][0]["parts"]
            .as_array()
            .ok_or_else(|| FactoryError::new("no parts"))?;
        let kinds: Vec<&str> = parts.iter().filter_map(|p| p["type"].as_str()).collect();
        assert_eq!(kinds, ["tool-a", "step-start", "tool-b"]);
        Ok(())
    }

    #[test]
    fn step_messages_are_cumulative_pairs() -> Result<(), FactoryError> {
        let steps = Steps::new(step(vec![call("a")]), vec![step(vec![call("b")])]);
        let body = with_ctx(|ctx| project(&steps, ctx))?;
        assert_eq!(
            body["steps"][0]["response"]["messages"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            body["steps"][1]["response"]["messages"]
                .as_array()
                .map(Vec::len),
            Some(4)
        );
        Ok(())
    }

    #[test]
    fn text_between_calls_in_a_step_keeps_call_identity() -> Result<(), FactoryError> {
        let first_call = ToolCall {
            item_id: "fc_0".to_owned(),
            call_id: "call_0".to_owned(),
            name: "a".to_owned(),
            arguments: "{\"input\":\"x\"}".to_owned(),
            result: Ok(json!({"out":1})),
        };
        let second_call = ToolCall {
            item_id: "fc_1".to_owned(),
            call_id: "call_1".to_owned(),
            name: "b".to_owned(),
            arguments: "{\"input\":\"y\"}".to_owned(),
            result: Ok(json!({"out":2})),
        };
        let mut reply = step(vec![first_call, second_call]);
        reply.response["output"] = json!([
            {"type":"function_call","id":"fc_0","call_id":"call_0","name":"a","arguments":"{\"input\":\"x\"}"},
            {"type":"message","id":"msg_9","content":[{"type":"output_text","text":"done"}]},
            {"type":"function_call","id":"fc_1","call_id":"call_1","name":"b","arguments":"{\"input\":\"y\"}"},
        ]);
        let steps = Steps::new(reply, vec![]);
        let body = with_ctx(|ctx| project(&steps, ctx))?;
        let first = &body["steps"][0];
        let content = first["content"]
            .as_array()
            .ok_or_else(|| FactoryError::new("no content"))?;
        assert_eq!(content[0]["toolCallId"], "call_0");
        assert_eq!(content[0]["input"], json!({"input":"x"}));
        assert_eq!(content[0]["providerOptions"]["openai"]["itemId"], "fc_0");
        assert_eq!(content[2]["toolCallId"], "call_1");
        assert_eq!(content[2]["input"], json!({"input":"y"}));
        assert_eq!(content[2]["providerOptions"]["openai"]["itemId"], "fc_1");
        assert_eq!(content[3]["toolCallId"], "call_1");
        assert_eq!(content[3]["input"], json!({"input":"y"}));
        assert_eq!(
            first["toolCalls"][1]["payload"]["args"],
            json!({"input":"y"})
        );
        assert_eq!(first["toolResults"][1]["payload"]["toolCallId"], "call_1");
        let parts = first["response"]["uiMessages"][0]["parts"]
            .as_array()
            .ok_or_else(|| FactoryError::new("no parts"))?;
        let kinds: Vec<&str> = parts.iter().filter_map(|p| p["type"].as_str()).collect();
        assert_eq!(kinds, ["tool-a", "tool-b", "text"]);
        Ok(())
    }

    #[test]
    fn finish_reason_follows_the_calls_not_the_text() -> Result<(), FactoryError> {
        let mut talking = step(vec![call("a")]);
        talking.response["output"] = json!([
            {"type":"message","id":"msg_1","content":[{"type":"output_text","text":"checking"}]}
        ]);
        let body = with_ctx(|ctx| project(&Steps::new(talking, vec![step(vec![])]), ctx))?;
        assert_eq!(body["steps"][0]["finishReason"], "tool-calls");
        assert_eq!(body["steps"][1]["finishReason"], "stop");
        Ok(())
    }

    #[test]
    fn usage_sums_across_steps() -> Result<(), FactoryError> {
        let steps = Steps::new(step(vec![call("a")]), vec![step(vec![call("b")])]);
        let body = with_ctx(|ctx| project(&steps, ctx))?;
        assert_eq!(body["totalUsage"]["inputTokens"], 8);
        assert_eq!(body["totalUsage"]["totalTokens"], 12);
        Ok(())
    }

    #[test]
    fn usage_extracts_and_sums_cached_and_reasoning_tokens() -> Result<(), FactoryError> {
        let mut first = step(vec![call("a")]);
        first.response["usage"] = json!({
            "input_tokens": 100,
            "input_tokens_details": {"cached_tokens": 60},
            "output_tokens": 20,
            "output_tokens_details": {"reasoning_tokens": 5},
            "total_tokens": 120,
        });
        let mut second = step(vec![]);
        second.response["usage"] = json!({
            "input_tokens": 150,
            "input_tokens_details": {"cached_tokens": 90},
            "output_tokens": 30,
            "output_tokens_details": {"reasoning_tokens": 10},
            "total_tokens": 180,
        });
        let body = with_ctx(|ctx| project(&Steps::new(first, vec![second]), ctx))?;

        let step0_usage = &body["steps"][0]["usage"];
        assert_eq!(step0_usage["cachedInputTokens"], 60);
        assert_eq!(step0_usage["raw"]["inputTokens"]["cacheRead"], 60);
        assert_eq!(step0_usage["raw"]["inputTokens"]["noCache"], 40);
        assert_eq!(step0_usage["reasoningTokens"], 5);
        assert_eq!(step0_usage["raw"]["outputTokens"]["reasoning"], 5);
        assert_eq!(step0_usage["raw"]["outputTokens"]["text"], 15);

        let total = &body["totalUsage"];
        assert_eq!(total["cachedInputTokens"], 150);
        assert_eq!(total["inputTokens"], 250);
        assert_eq!(total["outputTokens"], 50);
        assert_eq!(total["reasoningTokens"], 15);
        assert_eq!(total["totalTokens"], 300);
        assert_eq!(total["raw"]["inputTokens"]["cacheRead"], 150);
        assert_eq!(total["raw"]["inputTokens"]["noCache"], 100);
        assert_eq!(total["raw"]["inputTokens"]["total"], 250);
        assert_eq!(total["raw"]["outputTokens"]["reasoning"], 15);
        assert_eq!(total["raw"]["outputTokens"]["text"], 35);
        assert_eq!(total["raw"]["outputTokens"]["total"], 50);
        Ok(())
    }

    #[test]
    fn successful_registered_tool_outputs_match_captured_agent_and_workflow_shapes()
    -> Result<(), FactoryError> {
        let cases = [
            (
                "list-available-agents",
                json!({"agents":[{"id":"code-agent","outputShape":"Default: { text: string }. An entry-level outputSchema produces that schema instead."}]}),
            ),
            (
                "list-available-workflows",
                json!({"workflows":[{"id":"code-agent-input-processor"},{"id":"code-agent-output-processor"}]}),
            ),
        ];
        for (name, output) in cases {
            let mut calls = Vec::new();
            for index in 0..5 {
                let mut call = successful_call(name, output.clone());
                call.item_id = format!("fc_{index}");
                call.call_id = format!("call_{index}");
                calls.push(call);
            }
            let head = step(vec![calls.remove(0)]);
            let steps = Steps::new(
                head,
                calls.into_iter().map(|call| step(vec![call])).collect(),
            );
            let body = with_ctx(|ctx| project(&steps, ctx))?;
            assert_eq!(body["toolResults"].as_array().map(Vec::len), Some(5));
            assert_eq!(body["steps"].as_array().map(Vec::len), Some(5));
            let first = &body["steps"][0];
            assert_eq!(first["toolResults"][0]["payload"]["result"], output);
            assert_eq!(
                first["content"][1]["output"],
                json!({"type":"json", "value":output})
            );
            assert_eq!(
                first["response"]["uiMessages"][0]["parts"][0]["state"],
                "output-available"
            );
            assert_eq!(
                first["response"]["uiMessages"][0]["parts"][0]["output"],
                output
            );
            assert_eq!(
                first["response"]["dbMessages"][0]["content"]["parts"][0]["toolInvocation"]["state"],
                "result"
            );
            assert_eq!(
                first["response"]["dbMessages"][0]["content"]["parts"][0]["toolInvocation"]["result"],
                output
            );
            assert_eq!(
                first["response"]["messages"][1]["content"][0]["output"],
                json!({"type":"json", "value":output})
            );
        }
        Ok(())
    }
}
