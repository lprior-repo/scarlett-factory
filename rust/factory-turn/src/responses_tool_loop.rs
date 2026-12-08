//! The OpenAI Responses tool loop of a non-streaming generate call.
//!
//! The provider answers a step with `function_call` items. Each call is
//! answered with the original's not-found error text, its `function_call` and
//! `function_call_output` items are appended to the request input, and the
//! request is sent again. The loop stops at an answer without calls, or after
//! the step limit, in which case the last step's calls are still answered but
//! no further request is sent.

use serde_json::{Value, json};

use crate::FactoryError;
use crate::provider::{AsyncProvider, ProviderReply, WireRequest};
use crate::turn_tools::unknown_tool_message;

/// The `maxSteps` of a generate call in the original.
pub const MAX_STEPS: usize = 5;

/// One `function_call` of a step, answered with its `function_call_output`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The `id` of the function_call item (`fc_…`).
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    /// The `output` string sent back to the provider.
    pub output: String,
    /// The error text when the call was answered with an error, `None` on success.
    pub error: Option<String>,
}

/// One model step: the request sent for it, the provider's answer, and the
/// calls that answer made.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub request_body: Value,
    pub response: Value,
    pub calls: Vec<ToolCall>,
}

/// Whether a provider answer makes any `function_call`. An answer without one
/// is the same single step whether or not the loop runs.
pub fn has_tool_calls(response: &Value) -> bool {
    response
        .get("output")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
        })
}

/// Runs the tool loop from the provider's answer to the first step.
///
/// `registered` tells whether a tool name has a native handler. Native tool
/// execution has no recorded parity yet, so a registered call fails the loop
/// rather than being answered with a made-up result.
pub async fn run<P: AsyncProvider>(
    provider: &P,
    wire: &WireRequest,
    first: Value,
    registered: &(dyn Fn(&str) -> bool + Sync),
    available: &[&str],
) -> Result<Vec<Step>, FactoryError> {
    let mut steps = Vec::new();
    let mut body = wire.body.clone();
    let mut response = first;
    loop {
        let calls = answer_calls(&response, registered, available)?;
        let finished = calls.is_empty() || steps.len() + 1 == MAX_STEPS;
        let next = if finished {
            None
        } else {
            Some(append_turn(&body, &calls)?)
        };
        steps.push(Step {
            request_body: body,
            response,
            calls,
        });
        let Some(next) = next else {
            return Ok(steps);
        };
        body = next;
        let reply = provider
            .send(&WireRequest {
                path: wire.path.clone(),
                headers: wire.headers.clone(),
                body: body.clone(),
            })
            .await?;
        response = successful_body(reply)?;
    }
}

fn successful_body(reply: ProviderReply) -> Result<Value, FactoryError> {
    if (200..300).contains(&reply.status) {
        Ok(reply.body)
    } else {
        Err(FactoryError::new(format!(
            "provider answered {} during a tool step",
            reply.status
        )))
    }
}

fn answer_calls(
    response: &Value,
    registered: &(dyn Fn(&str) -> bool + Sync),
    available: &[&str],
) -> Result<Vec<ToolCall>, FactoryError> {
    let Some(items) = response.get("output").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut calls = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        let field = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| FactoryError::new(format!("function_call without {key}")))
        };
        let name = field("name")?;
        if registered(&name) {
            return Err(FactoryError::new(format!(
                "tool {name} has a native handler; its execution has no recorded parity"
            )));
        }
        let error = unknown_tool_message(&name, available);
        calls.push(ToolCall {
            item_id: field("id")?,
            call_id: field("call_id")?,
            arguments: field("arguments")?,
            output: json!({ "error": error }).to_string(),
            error: Some(error),
            name,
        });
    }
    Ok(calls)
}

fn append_turn(body: &Value, calls: &[ToolCall]) -> Result<Value, FactoryError> {
    let mut next = body.clone();
    let input = next
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| FactoryError::new("request has no input array"))?;
    for call in calls {
        input.push(json!({
            "arguments": call.arguments,
            "call_id": call.call_id,
            "name": call.name,
            "type": "function_call",
        }));
        input.push(json!({
            "call_id": call.call_id,
            "output": call.output,
            "type": "function_call_output",
        }));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    struct Scripted {
        replies: Mutex<VecDeque<ProviderReply>>,
        sent: Mutex<Vec<Value>>,
    }

    impl AsyncProvider for Scripted {
        async fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
            let mut sent = self
                .sent
                .lock()
                .map_err(|_| FactoryError::new("poisoned"))?;
            sent.push(request.body.clone());
            let mut replies = self
                .replies
                .lock()
                .map_err(|_| FactoryError::new("poisoned"))?;
            replies
                .pop_front()
                .ok_or_else(|| FactoryError::new("no scripted reply"))
        }
    }

    fn call_reply(call_id: &str) -> Value {
        json!({
            "id": "resp",
            "output": [{
                "arguments": "{\"input\":\"x\"}",
                "call_id": call_id,
                "id": format!("fc_{call_id}"),
                "name": "ghost_tool",
                "type": "function_call",
            }],
        })
    }

    fn wire() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({"model": "gpt-4o-mini", "input": [{"role": "user", "content": "hi"}]}),
        }
    }

    fn ok(body: Value) -> ProviderReply {
        ProviderReply { status: 200, body }
    }

    #[tokio::test]
    async fn unknown_tool_is_answered_with_not_found_and_the_loop_resends()
    -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([ok(json!({"id":"r2","output":[]}))])),
            sent: Mutex::new(Vec::new()),
        };
        let steps = run(
            &provider,
            &wire(),
            call_reply("c1"),
            &|_| false,
            &["ghost_tool"],
        )
        .await?;
        let [first, second] = steps.as_slice() else {
            return Err(FactoryError::new("expected two steps"));
        };
        let call = first
            .calls
            .first()
            .ok_or_else(|| FactoryError::new("no call"))?;
        assert_eq!(
            call.error.as_deref(),
            Some(
                "Tool \"ghost_tool\" not found. Available tools: ghost_tool. Call tools by their exact name only — never add prefixes, namespaces, or colons."
            )
        );
        assert!(second.calls.is_empty());
        let sent = provider
            .sent
            .lock()
            .map_err(|_| FactoryError::new("poisoned"))?;
        let [resent] = sent.as_slice() else {
            return Err(FactoryError::new("expected one resend"));
        };
        let input = resent["input"]
            .as_array()
            .ok_or_else(|| FactoryError::new("no input"))?;
        assert_eq!(input.len(), 3);
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], "c1");
        Ok(())
    }

    #[tokio::test]
    async fn loop_stops_at_the_step_limit_without_a_further_request() -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(
                (0..MAX_STEPS)
                    .map(|i| ok(call_reply(&format!("c{i}"))))
                    .collect(),
            ),
            sent: Mutex::new(Vec::new()),
        };
        let steps = run(
            &provider,
            &wire(),
            call_reply("c0"),
            &|_| false,
            &["ghost_tool"],
        )
        .await?;
        assert_eq!(steps.len(), MAX_STEPS);
        assert!(steps.iter().all(|step| step.calls.len() == 1));
        let sent_count = provider
            .sent
            .lock()
            .map_err(|_| FactoryError::new("poisoned"))?
            .len();
        assert_eq!(sent_count, MAX_STEPS - 1);
        Ok(())
    }

    #[tokio::test]
    async fn registered_tool_fails_instead_of_inventing_a_result() {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::new()),
            sent: Mutex::new(Vec::new()),
        };
        let result = run(
            &provider,
            &wire(),
            call_reply("c0"),
            &|name| name == "ghost_tool",
            &["ghost_tool"],
        )
        .await;
        assert!(result.is_err());
    }
}
