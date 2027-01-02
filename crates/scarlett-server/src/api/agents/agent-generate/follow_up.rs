use super::super::agent_subscribe::{FollowUp, ThreadRunGuard};
use super::{
    AgentProvider, RigHttp, WireKind, WireRequest, memory, response_text,
    text_completion,
};
use super::openai::output_text;
use axum::{http::HeaderMap, response::Response};
use serde_json::{Value, json};

pub(super) fn extend(
    wire: &mut WireRequest,
    provider: AgentProvider,
    assistant: &str,
    follow_ups: &[FollowUp],
) -> Result<(), ()> {
    let openai = matches!(provider, AgentProvider::Native(WireKind::OpenAi));
    let messages = wire
        .body
        .get_mut(if openai { "input" } else { "messages" })
        .and_then(Value::as_array_mut)
        .ok_or(())?;
    if !assistant.is_empty() {
        messages.push(json!({"role":"assistant","content":[{"type":if openai {"output_text"}else{"text"},"text":assistant}]}));
    }
    for pending in follow_ups {
        messages.push(json!({"role":"user","content":[{"type":if openai {"input_text"}else{"text"},"text":pending.text}]}));
    }
    Ok(())
}

pub(super) async fn complete(
    guard: &ThreadRunGuard,
    provider: AgentProvider,
    wire: &mut WireRequest,
    http: &RigHttp,
    mut run: Option<&mut memory::Run>,
    headers: &HeaderMap,
    mut response: (HeaderMap, Value),
) -> Result<(HeaderMap, Value), Response> {
    loop {
        if matches!(provider, AgentProvider::Native(WireKind::OpenAi))
            && scarlett_runtime::turn::responses_tool_loop::has_tool_calls(&response.1)
        {
            return Ok(response);
        }
        let pending = guard.take_follow_ups();
        if pending.is_empty() {
            return Ok(response);
        }
        let text = match provider {
            AgentProvider::Native(WireKind::OpenAi) => {
                output_text(&response.1).unwrap_or_default().to_owned()
            }
            AgentProvider::Native(WireKind::Anthropic) => {
                text_completion::anthropic_text(&response.1)
            }
            AgentProvider::Chat(_) => return Err(response_text::invalid_response(headers)),
        };
        extend(wire, provider, &text, &pending)
            .map_err(|_| response_text::invalid_response(headers))?;
        if let Some(run) = run.as_deref_mut() {
            run.append_follow_ups(&text, pending);
        }
        http.advance_funded_call().map_err(|error| super::provider_transport_error(&error, headers))?;
        response = response_text::send(http, wire, headers).await?;
    }
}
