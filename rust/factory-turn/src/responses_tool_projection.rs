use serde_json::{Value, json};

use crate::FactoryError;
use crate::responses_tool_loop::{Step, Steps, ToolCall};

pub struct Context<'a> {
    pub model_id: &'a str,
    pub user_text: &'a str,
    pub created_at: &'a str,
    pub timestamp: i64,
    pub run_id: &'a str,
    pub message_id: &'a str,
    pub response_headers: &'a Value,
    pub estimate: Option<fn(&Value) -> Value>,
}

fn arguments_input(call: &ToolCall) -> Result<Value, FactoryError> {
    serde_json::from_str(&call.arguments)
        .map_err(|_| FactoryError::new("tool call arguments are not JSON"))
}

fn error_text(call: &ToolCall) -> &str {
    call.error.as_deref().unwrap_or_default()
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

fn call_and_result(call: &ToolCall, metadata: &Value) -> Result<(Value, Value), FactoryError> {
    let call_part = json!({
        "input": arguments_input(call)?,
        "providerOptions": metadata,
        "toolCallId": call.call_id,
        "toolName": call.name,
        "type": "tool-call",
    });
    let result_part = json!({
        "input": arguments_input(call)?,
        "output": {"type": "error-text", "value": error_text(call)},
        "toolCallId": call.call_id,
        "toolName": call.name,
        "type": "tool-result",
    });
    Ok((call_part, result_part))
}

fn db_part(call: &ToolCall, created_at: &str) -> Result<Value, FactoryError> {
    Ok(json!({
        "createdAt": created_at,
        "providerMetadata": {"openai": {"itemId": call.item_id}},
        "toolInvocation": {
            "args": arguments_input(call)?,
            "errorText": error_text(call),
            "state": "output-error",
            "toolCallId": call.call_id,
            "toolName": call.name,
        },
        "type": "tool-invocation",
        "updatedAt": created_at,
    }))
}

fn ui_part(call: &ToolCall, db: &Value) -> Value {
    json!({
        "callProviderMetadata": db["providerMetadata"],
        "errorText": error_text(call),
        "input": db["toolInvocation"]["args"],
        "state": "output-error",
        "toolCallId": call.call_id,
        "type": format!("tool-{}", call.name),
    })
}

type AssistantParts = (Vec<Value>, Vec<Value>, Vec<usize>);

fn assistant_parts(steps: &Steps, ctx: &Context<'_>) -> Result<AssistantParts, FactoryError> {
    let mut db = Vec::new();
    let mut ui = Vec::new();
    let mut ends = Vec::with_capacity(steps.count());
    for (index, step) in steps.iter().enumerate() {
        if index > 0 {
            let mut start = json!({"createdAt":ctx.created_at, "type":"step-start"});
            if ctx.estimate.is_some() {
                start["model"] = format!("openai/{}", ctx.model_id).into();
            }
            db.push(start.clone());
            ui.push(start);
        }
        for call in &step.calls {
            let mut part = db_part(call, ctx.created_at)?;
            if let Some(estimate) = ctx.estimate {
                part["providerMetadata"]["mastra"] = estimate(&part["toolInvocation"]);
            }
            ui.push(ui_part(call, &part));
            db.push(part);
        }
        ends.push(ui.len());
    }
    Ok((db, ui, ends))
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
    json!({
        "content": {
            "format": 2,
            "metadata": {"modelId": ctx.model_id, "provider": "openai"},
            "parts": parts,
        },
        "createdAt": ctx.created_at,
        "id": ctx.message_id,
        "role": "assistant",
    })
}

fn step_value(
    index: usize,
    step: &Step,
    ctx: &Context<'_>,
    db_parts: &[Value],
    ui_parts: &[Value],
    messages: &mut Vec<Value>,
) -> Result<(Value, Value), FactoryError> {
    let mut content = Vec::with_capacity(step.calls.len() * 2);
    let mut calls_json = Vec::with_capacity(step.calls.len());
    for (call, part) in step
        .calls
        .iter()
        .zip(&ui_parts[ui_parts.len() - step.calls.len()..])
    {
        let metadata = &part["callProviderMetadata"];
        let (call_part, mut result_part) = call_and_result(call, metadata)?;
        messages.push(json!({"content":[call_part],"role":"assistant"}));
        content.push(call_part);
        content.push(result_part.clone());
        result_part["providerOptions"] = metadata.clone();
        messages.push(json!({"content":[result_part],"role":"tool"}));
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
        "toolResults": [],
        "usage": usage,
        "warnings": [],
    });
    Ok((value, usage))
}

pub fn project(steps: &Steps, ctx: &Context<'_>) -> Result<Value, FactoryError> {
    let last = steps.terminal();
    let (db_all, ui_all, ui_ends) = assistant_parts(steps, ctx)?;

    let mut step_values = Vec::with_capacity(steps.count());
    let mut usages = Vec::with_capacity(steps.count());
    let mut tool_calls = Vec::new();
    let mut messages = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let ui_end = ui_ends[index];
        let (value, usage) =
            step_value(index, step, ctx, &db_all, &ui_all[..ui_end], &mut messages)?;
        if let Some(calls) = value["toolCalls"].as_array() {
            tool_calls.extend(calls.iter().cloned());
        }
        usages.push(usage);
        step_values.push(value);
    }
    let total_usage = sum_usage(&usages);

    let meta = json!({"modelId": ctx.model_id, "provider": "openai"});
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
    let assistant = json!({
        "content": {"format": 2, "metadata": meta, "parts": db_all},
        "createdAt": ctx.created_at,
        "id": ctx.message_id,
        "role": "assistant",
    });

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
        "toolResults": [],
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
            estimate: None,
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
