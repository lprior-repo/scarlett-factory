//! The generate body of a tool-calling run: the steps the loop took, projected
//! into the shape the original's `generate` returns.
//!
//! A call the tool loop could not run (unknown tool) appears as a DB/UI
//! `tool-invocation` part in the `output-error` state, a `tool-call` plus
//! `tool-result` pair in the step content, and an assistant/tool message pair
//! in the aggregated `messages`. Consecutive steps are joined by `step-start`.
//! Per step, the UI parts and the step messages are the prefix up to that step;
//! the step's DB message carries the whole run's parts.

use serde_json::{Value, json};

use crate::FactoryError;
use crate::responses_tool_loop::{Step, Steps, ToolCall};

/// Identifiers and text shared by every message of one run.
pub struct Context<'a> {
    pub model_id: &'a str,
    pub user_text: &'a str,
    /// ISO timestamp for `createdAt` values.
    pub created_at: &'a str,
    /// Epoch milliseconds for UI `metadata.createdAt`.
    pub timestamp: i64,
    pub run_id: &'a str,
    pub message_id: &'a str,
    pub response_headers: &'a Value,
}

fn arguments_input(call: &ToolCall) -> Result<Value, FactoryError> {
    serde_json::from_str(&call.arguments)
        .map_err(|_| FactoryError::new("tool call arguments are not JSON"))
}

/// The parsed output of a call that ran, as the provider was sent it.
fn output_value(call: &ToolCall) -> Result<Value, FactoryError> {
    serde_json::from_str(&call.output)
        .map_err(|_| FactoryError::new("tool output is not JSON"))
}

fn response_id(value: &Value) -> &str {
    value["id"].as_str().unwrap_or_default()
}

fn usage_of(response: &Value) -> Value {
    let input = response["usage"]["input_tokens"].as_u64().unwrap_or(0);
    let output = response["usage"]["output_tokens"].as_u64().unwrap_or(0);
    let total = response["usage"]["total_tokens"].as_u64().unwrap_or(0);
    json!({
        "cachedInputTokens": 0,
        "inputTokens": input,
        "outputTokens": output,
        "raw": {
            "inputTokens": {"cacheRead": 0, "noCache": input, "total": input},
            "outputTokens": {"reasoning": 0, "text": output, "total": output},
            "raw": response["usage"],
        },
        "reasoningTokens": 0,
        "totalTokens": total,
    })
}

fn sum_usage(usages: &[Value]) -> Value {
    let sum = |key: &str| -> u64 { usages.iter().map(|u| u[key].as_u64().unwrap_or(0)).sum() };
    let mut total = usages.first().cloned().unwrap_or(Value::Null);
    total["inputTokens"] = json!(sum("inputTokens"));
    total["outputTokens"] = json!(sum("outputTokens"));
    total["totalTokens"] = json!(sum("totalTokens"));
    total
}

/// The `tool-call` and `tool-result` parts for one call.
fn call_and_result(call: &ToolCall) -> Result<(Value, Value), FactoryError> {
    let call_part = json!({
        "input": arguments_input(call)?,
        "providerOptions": {"openai": {"itemId": call.item_id}},
        "toolCallId": call.call_id,
        "toolName": call.name,
        "type": "tool-call",
    });
    let output = match &call.error {
        Some(text) => json!({"type": "error-text", "value": text}),
        None => json!({"type": "json", "value": output_value(call)?}),
    };
    let result_part = json!({
        "input": arguments_input(call)?,
        "output": output,
        "toolCallId": call.call_id,
        "toolName": call.name,
        "type": "tool-result",
    });
    Ok((call_part, result_part))
}

/// The `toolResults` entry for a call that ran; `None` for a call that failed.
fn tool_result_entry(call: &ToolCall, run_id: &str) -> Result<Option<Value>, FactoryError> {
    if call.error.is_some() {
        return Ok(None);
    }
    Ok(Some(json!({
        "from": "AGENT",
        "payload": {
            "args": arguments_input(call)?,
            "providerMetadata": {"openai": {"itemId": call.item_id}},
            "result": output_value(call)?,
            "toolCallId": call.call_id,
            "toolName": call.name,
        },
        "runId": run_id,
        "type": "tool-result",
    })))
}

/// The DB `tool-invocation` part for one call.
fn db_part(call: &ToolCall, created_at: &str) -> Result<Value, FactoryError> {
    let invocation = match &call.error {
        Some(text) => json!({
            "args": arguments_input(call)?,
            "errorText": text,
            "state": "output-error",
            "toolCallId": call.call_id,
            "toolName": call.name,
        }),
        None => json!({
            "args": arguments_input(call)?,
            "result": output_value(call)?,
            "state": "result",
            "toolCallId": call.call_id,
            "toolName": call.name,
        }),
    };
    Ok(json!({
        "createdAt": created_at,
        "providerMetadata": {"openai": {"itemId": call.item_id}},
        "toolInvocation": invocation,
        "type": "tool-invocation",
        "updatedAt": created_at,
    }))
}

/// The UI `tool-<name>` part for one call.
fn ui_part(call: &ToolCall) -> Result<Value, FactoryError> {
    Ok(match &call.error {
        Some(text) => json!({
            "callProviderMetadata": {"openai": {"itemId": call.item_id}},
            "errorText": text,
            "input": arguments_input(call)?,
            "state": "output-error",
            "toolCallId": call.call_id,
            "type": format!("tool-{}", call.name),
        }),
        None => json!({
            "callProviderMetadata": {"openai": {"itemId": call.item_id}},
            "input": arguments_input(call)?,
            "output": output_value(call)?,
            "state": "output-available",
            "toolCallId": call.call_id,
            "type": format!("tool-{}", call.name),
        }),
    })
}

fn step_start(created_at: &str) -> Value {
    json!({"createdAt": created_at, "type": "step-start"})
}

/// The assistant parts of every step, in DB and UI form. A `step-start` sits
/// between consecutive steps. Returns (DB parts, UI parts, UI prefix length per
/// step) so per-step UI prefixes can be sliced without rebuilding them.
/// DB parts, UI parts, and the UI length after each step.
type AssistantParts = (Vec<Value>, Vec<Value>, Vec<usize>);

fn assistant_parts(steps: &Steps, created_at: &str) -> Result<AssistantParts, FactoryError> {
    let mut db = Vec::new();
    let mut ui = Vec::new();
    let mut ends = Vec::with_capacity(steps.count());
    for (index, step) in steps.iter().enumerate() {
        if index > 0 {
            db.push(step_start(created_at));
            ui.push(step_start(created_at));
        }
        for call in &step.calls {
            db.push(db_part(call, created_at)?);
            ui.push(ui_part(call)?);
        }
        ends.push(ui.len());
    }
    Ok((db, ui, ends))
}

/// The DB assistant parts of a tool run: each call's invocation and result,
/// with a `step-start` between consecutive steps.
pub fn assistant_db_parts(steps: &Steps, created_at: &str) -> Result<Vec<Value>, FactoryError> {
    assistant_parts(steps, created_at).map(|(db, _, _)| db)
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
    let invocations: Vec<Value> = parts
        .iter()
        .filter(|part| part["type"] == "tool-invocation")
        .map(|part| part["toolInvocation"].clone())
        .collect();
    let mut content = json!({
        "format": 2,
        "metadata": {"modelId": ctx.model_id, "provider": "openai"},
        "parts": parts,
    });
    if !invocations.is_empty() {
        content["toolInvocations"] = Value::Array(invocations);
    }
    json!({
        "content": content,
        "createdAt": ctx.created_at,
        "id": ctx.message_id,
        "role": "assistant",
    })
}

/// One step as the original reports it. `messages` is the aggregated pair
/// prefix up to and including this step; `ui_parts` is the matching UI prefix.
fn step_value(
    index: usize,
    step: &Step,
    ctx: &Context<'_>,
    db_parts: &[Value],
    ui_parts: &[Value],
    messages: &[Value],
) -> Result<(Value, Value), FactoryError> {
    let mut content = Vec::with_capacity(step.calls.len() * 2);
    let mut calls_json = Vec::with_capacity(step.calls.len());
    let mut results_json = Vec::with_capacity(step.calls.len());
    for call in &step.calls {
        let (call_part, result_part) = call_and_result(call)?;
        content.push(call_part);
        content.push(result_part);
        calls_json.push(json!({
            "from": "AGENT",
            "payload": {
                "args": arguments_input(call)?,
                "providerMetadata": {"openai": {"itemId": call.item_id}},
                "toolCallId": call.call_id,
                "toolName": call.name,
            },
            "runId": ctx.run_id,
            "type": "tool-call",
        }));
        if let Some(entry) = tool_result_entry(call, ctx.run_id)? {
            results_json.push(entry);
        }
    }
    let usage = usage_of(&step.response);
    let step_response = json!({
        "body": step.response,
        "dbMessages": [db_message(ctx, db_parts)],
        "headers": ctx.response_headers,
        "id": response_id(&step.response),
        "messages": messages,
        "modelId": ctx.model_id,
        "modelMetadata": model_metadata(ctx),
        "timestamp": ctx.created_at,
        "uiMessages": [ui_message(ctx, ui_parts)],
    });
    let value = json!({
        "content": content,
        "dynamicToolCalls": [],
        "dynamicToolResults": [],
        "files": [],
        "finishReason": "tool-calls",
        "providerMetadata": {"openai": {"responseId": response_id(&step.response)}},
        "reasoning": [],
        "reasoningText": "",
        "request": {"body": step.request_body},
        "response": step_response,
        "sources": [],
        "staticToolCalls": [],
        "staticToolResults": [],
        "stepType": if index == 0 { "initial" } else { "tool-result" },
        "text": "",
        "toolCalls": calls_json,
        "toolResults": results_json,
        "usage": usage,
        "warnings": [],
    });
    Ok((value, usage))
}

/// Projects the steps of a tool-calling run into the generate body.
pub fn project(steps: &Steps, ctx: &Context<'_>) -> Result<Value, FactoryError> {
    let last = steps.terminal();
    let (db_all, ui_all, ui_ends) = assistant_parts(steps, ctx.created_at)?;

    let mut step_values = Vec::with_capacity(steps.count());
    let mut usages = Vec::with_capacity(steps.count());
    let mut tool_calls = Vec::new();
    let mut tool_results = Vec::new();
    let mut messages = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        for call in &step.calls {
            let (call_part, mut result_part) = call_and_result(call)?;
            result_part["providerOptions"] = json!({"openai": {"itemId": call.item_id}});
            messages.push(json!({"content": [call_part], "role": "assistant"}));
            messages.push(json!({"content": [result_part], "role": "tool"}));
        }
        let ui_end = ui_ends[index];
        let (value, usage) = step_value(index, step, ctx, &db_all, &ui_all[..ui_end], &messages)?;
        if let Some(results) = value["toolResults"].as_array() {
            tool_results.extend(results.iter().cloned());
        }
        if let Some(calls) = value["toolCalls"].as_array() {
            tool_calls.extend(calls.iter().cloned());
        }
        usages.push(usage);
        step_values.push(value);
    }
    let total_usage = sum_usage(&usages);

    let response = json!({
        "body": last.response,
        "dbMessages": [db_message(ctx, &db_all)],
        "headers": ctx.response_headers,
        "id": response_id(&last.response),
        "messages": messages,
        "modelId": ctx.model_id,
        "modelMetadata": model_metadata(ctx),
        "timestamp": ctx.created_at,
        "uiMessages": [ui_message(ctx, &ui_all)],
    });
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
    let assistant = db_message(ctx, &db_all);

    Ok(json!({
        "files": [],
        "finishReason": "tool-calls",
        "messages": [user, assistant],
        "providerMetadata": {"openai": {"responseId": response_id(&last.response)}},
        "reasoning": [],
        "rememberedMessages": [],
        "request": {"body": last.request_body},
        "response": response,
        "runId": ctx.run_id,
        "sources": [],
        "steps": step_values,
        "text": "",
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
            output: String::new(),
            error: Some("not found".to_owned()),
        }
    }

    fn with_ctx<T>(f: impl FnOnce(&Context<'_>) -> T) -> T {
        let headers = json!({});
        f(&Context {
            model_id: "gpt-4o-mini",
            user_text: "[tool:ghost]",
            created_at: "2026-01-01T00:00:00.000Z",
            timestamp: 1,
            run_id: "run",
            message_id: "msg",
            response_headers: &headers,
        })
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
    fn usage_sums_across_steps() -> Result<(), FactoryError> {
        let steps = Steps::new(step(vec![call("a")]), vec![step(vec![call("b")])]);
        let body = with_ctx(|ctx| project(&steps, ctx))?;
        assert_eq!(body["totalUsage"]["inputTokens"], 8);
        assert_eq!(body["totalUsage"]["totalTokens"], 12);
        Ok(())
    }
}
