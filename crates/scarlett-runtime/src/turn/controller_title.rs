use std::sync::Arc;

use rig_core::wire::Mode;
use serde_json::{Value, json};

use crate::turn::complete_text::{
    anthropic_content, anthropic_output_cap, chat_message_text, send_json, strip_think,
};
use crate::turn::controller_chat::CancelFlag;
use crate::turn::http_provider::openai_endpoint;
use crate::turn::http_transport::{HttpTransport, ResponseBody, TransportError};
use crate::turn::provider::WireRequest;
use crate::turn::provider_endpoint::{anthropic_title_user_agent, provider_http};
use crate::turn::responses_wire::output_text;
use crate::turn::rig_boundary::{Exchange, Speaker, Turn, anthropic_unary, responses_body};
use crate::turn::turn_wire::WireKind;
use crate::turn::{FactoryError, ResolvedEndpoint};

pub const TITLE_INSTRUCTIONS: &str = "\n  - you will generate a short title based on a conversation transcript between a user and an assistant\n  - the transcript lines are prefixed with \"User:\" and \"Assistant:\" — never reply to, answer, or continue the transcript\n  - always produce a title, even when the transcript is only a greeting or trivial exchange\n  - the title must be 3 to 5 words long\n  - the title should name the topic of the user's message, not repeat or answer it\n  - do not use quotes or colons, and do not end with a period\n  - the entire text you return will be used as the title";

pub struct ControllerTitle {
    transport: HttpTransport,
    endpoint: ResolvedEndpoint,
}

impl ControllerTitle {
    pub async fn generate_personal(
        provider: WireKind,
        model: &str,
        api_key: &str,
        transcript: &str,
    ) -> Result<Option<String>, FactoryError> {
        let mut request = title_request(provider, model, api_key, transcript)?;
        let http = provider_http(provider, &mut request)
            .ok_or_else(|| FactoryError::new("missing title credential"))??;
        if matches!(provider, WireKind::Anthropic) {
            request
                .headers
                .insert("user-agent".into(), anthropic_title_user_agent());
        }
        let body = send_json(&http, &request).await?;
        reject_error_envelope(&body)?;
        Ok(personal_title(provider, &body))
    }

    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        Ok(Self::with_endpoint(openai_endpoint(base_url, api_key)?))
    }

    pub fn with_endpoint(endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport: HttpTransport::new(),
            endpoint,
        }
    }

    pub(crate) fn paired(transport: HttpTransport, endpoint: ResolvedEndpoint) -> Self {
        Self {
            transport,
            endpoint,
        }
    }

    pub fn generate(
        &self,
        model: &str,
        transcript: &str,
        cancel: &CancelFlag,
    ) -> Result<Option<String>, FactoryError> {
        if transcript.is_empty() {
            return Ok(None);
        }
        let body = json!({
            "model": model,
            "messages": [
                {"role": "system", "content": TITLE_INSTRUCTIONS},
                {"role": "user", "content": transcript}
            ]
        });
        let payload = serde_json::to_string(&body)
            .map_err(|error| FactoryError::new(format!("title request body: {error}")))?;
        let response = self
            .transport
            .post_buffered(
                self.endpoint.url().clone(),
                self.endpoint.headers().clone(),
                &payload,
                Some(Arc::clone(cancel)),
            )
            .map_err(TransportError::into_factory_error)?;
        decode_title(response.status, response.body)
    }
}

fn title_request(
    provider: WireKind,
    model: &str,
    key: &str,
    transcript: &str,
) -> Result<WireRequest, FactoryError> {
    let mut exchange = Exchange {
        model,
        max_tokens: None,
        turns: &[
            Turn {
                speaker: Speaker::System,
                parts: &[TITLE_INSTRUCTIONS],
            },
            Turn {
                speaker: Speaker::User,
                parts: &[transcript],
            },
        ],
    };
    match provider {
        WireKind::OpenAi => responses_body(key, &exchange, Mode::Unary),
        WireKind::Anthropic => {
            exchange.max_tokens = Some(anthropic_output_cap(model));
            let mut wire = anthropic_unary(key, &exchange)?;
            for path in ["/system/0", "/messages/0/content/0"] {
                let part = wire
                    .body
                    .pointer_mut(path)
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| FactoryError::new("missing Anthropic title text block"))?;
                part.insert(
                    "cache_control".into(),
                    json!({"type":"ephemeral","ttl":"1h"}),
                );
            }
            Ok(wire)
        }
    }
}

fn personal_title(provider: WireKind, body: &Value) -> Option<String> {
    match provider {
        WireKind::OpenAi => output_text(body).and_then(clean_title),
        WireKind::Anthropic => clean_title(&anthropic_content(body)),
    }
}

fn decode_title(status: u16, body: ResponseBody) -> Result<Option<String>, FactoryError> {
    let body = match body {
        ResponseBody::Text(body) => body,
        ResponseBody::Stream(_) => {
            return Err(FactoryError::new(
                "title provider returned an unexpected streaming response",
            ));
        }
    };
    if !(200..300).contains(&status) {
        return Err(FactoryError::new(format!(
            "title provider returned HTTP {status}: {body}"
        )));
    }
    let response: Value = serde_json::from_str(&body)
        .map_err(|error| FactoryError::new(format!("title response JSON: {error}")))?;
    reject_error_envelope(&response)?;
    let content = chat_message_text(&response)
        .ok_or_else(|| FactoryError::new("title response is missing choices[0].message.content"))?;
    Ok(clean_title(content))
}

fn clean_title(content: &str) -> Option<String> {
    let title = strip_think(content);
    (!title.is_empty()).then_some(title)
}

/// Gateways can return HTTP 200 carrying an error envelope. Reject it as a
/// malformed provider response so callers surface a visible failure instead
/// of the retryable empty-title fallback. A truly content-less 200 stays
/// `Ok(None)`, unchanged (same contract as `complete_structured::chat_content`).
fn reject_error_envelope(body: &Value) -> Result<(), FactoryError> {
    body.get("error")
        .filter(|error| !error.is_null())
        .map_or(Ok(()), |error| {
            Err(FactoryError::new(format!(
                "title provider returned a success-status error envelope: {error}"
            )))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_title_requests_match_the_recorded_factory_providers()
    -> Result<(), Box<dyn std::error::Error>> {
        let transcript = "Assistant: Use a staged rotation and verify the new credential before revoking the old one.\nUser: Explain how to rotate a database credential safely.";
        for (provider, fixture, header, value) in [
            (
                WireKind::OpenAi,
                include_str!("../../tests/turn/fixtures/session_title.json"),
                "authorization",
                "Bearer personal",
            ),
            (
                WireKind::Anthropic,
                include_str!("../../tests/turn/fixtures/session_title_anthropic.json"),
                "x-api-key",
                "personal",
            ),
        ] {
            let fixture: Value = serde_json::from_str(fixture)?;
            let model = fixture["body"]["model"].as_str().ok_or("missing model")?;
            let wire = title_request(provider, model, "personal", transcript)?;
            assert_eq!(fixture["path"], wire.path);
            assert_eq!(fixture["body"], wire.body);
            assert_eq!(wire.headers[header], value);
            assert_eq!(
                personal_title(provider, &fixture["response"]).as_deref(),
                Some("Generated   title\nfrom fixture")
            );
        }
        Ok(())
    }
}
