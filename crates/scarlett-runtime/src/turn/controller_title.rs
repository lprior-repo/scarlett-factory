use rig_core::wire::Mode;
use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;
use crate::turn::provider_endpoint::provider_http;
use crate::turn::provider_reply::{
    anthropic_content, anthropic_output_cap, send_json, strip_think,
};
use crate::turn::responses_wire::output_text;
use crate::turn::rig_boundary::{Exchange, Speaker, Turn, anthropic_unary, responses_body};
use crate::turn::turn_wire::WireKind;

pub const TITLE_INSTRUCTIONS: &str = "\n  - you will generate a short title based on a conversation transcript between a user and an assistant\n  - the transcript lines are prefixed with \"User:\" and \"Assistant:\" — never reply to, answer, or continue the transcript\n  - always produce a title, even when the transcript is only a greeting or trivial exchange\n  - the title must be 3 to 5 words long\n  - the title should name the topic of the user's message, not repeat or answer it\n  - do not use quotes or colons, and do not end with a period\n  - the entire text you return will be used as the title";

pub async fn generate_personal(
    provider: WireKind,
    model: &str,
    api_key: &str,
    transcript: &str,
) -> Result<Option<String>, FactoryError> {
    let mut request = title_request(provider, model, api_key, transcript)?;
    let http = provider_http(provider, &mut request)
        .ok_or_else(|| FactoryError::new("missing title credential"))??;
    let body = send_json(&http, &request).await?;
    reject_error_envelope(&body)?;
    Ok(personal_title(provider, &body))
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
            let system = wire
                .body
                .pointer_mut("/system/0")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| FactoryError::new("missing Anthropic title text block"))?;
            system.insert(
                "cache_control".into(),
                json!({"type":"ephemeral","ttl":"1h"}),
            );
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
    fn anthropic_title_request_caches_only_static_system_prompt() -> Result<(), FactoryError> {
        let wire = title_request(
            WireKind::Anthropic,
            "claude-sonnet-4-6",
            "test-key",
            "User: hi\nAssistant: hello",
        )?;
        assert_eq!(wire.path, "/v1/messages");
        assert_eq!(wire.body["max_tokens"], 128_000);
        assert_eq!(
            wire.body["system"][0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );
        assert!(
            wire.body["messages"][0]["content"][0]
                .get("cache_control")
                .is_none(),
            "dynamic per-session transcript must not carry cache_control"
        );
        Ok(())
    }

    #[test]
    fn openai_title_request_uses_responses_without_anthropic_cache_control()
    -> Result<(), FactoryError> {
        let wire = title_request(
            WireKind::OpenAi,
            "gpt-4o-mini",
            "test-key",
            "User: hi\nAssistant: hello",
        )?;
        assert_eq!(wire.path, "/v1/responses");
        assert_eq!(wire.body["model"], "gpt-4o-mini");
        assert_eq!(wire.body["input"][0]["role"], "system");
        assert_eq!(wire.body["input"][1]["role"], "user");
        assert!(wire.body.get("cache_control").is_none());
        Ok(())
    }
}
