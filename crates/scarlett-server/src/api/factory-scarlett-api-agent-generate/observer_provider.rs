use std::borrow::Cow;

use scarlett_runtime::observation::observe::request::ObserverTextRequest;
use scarlett_runtime::turn::{
    FactoryError, complete_text::anthropic_content, provider::WireRequest, reply_source::Streamed,
    rig_http::RigHttp, step_observer::NoObserver, turn_wire::WireKind,
};
use serde_json::{Value, json};

use super::request::{Part, Turn, apply_openai_cache, provider_request, provider_request_with_key};

const OBSERVER_PROMPT_CACHE_KEY: &str = "scarlett:om-observer";

fn apply_observer_cache(provider: WireKind, model_id: &str, body: &mut Value) {
    match provider {
        WireKind::Anthropic => {
            if let Some(block) = body
                .get_mut("system")
                .and_then(Value::as_array_mut)
                .and_then(|blocks| blocks.last_mut())
                .filter(|block| block.is_object())
            {
                block["cache_control"] = json!({"type": "ephemeral"});
            }
        }
        WireKind::OpenAi => {
            apply_openai_cache(model_id, Some(OBSERVER_PROMPT_CACHE_KEY), body);
        }
    }
}

fn build_request(
    provider: WireKind,
    model_id: &str,
    request: &ObserverTextRequest,
    api_key: Option<&str>,
) -> Result<WireRequest, FactoryError> {
    let turn = Turn {
        role: "user",
        parts: request
            .user_content
            .iter()
            .map(|text| Part::Text(Cow::Borrowed(text)))
            .collect(),
    };
    let mut wire = match api_key {
        Some(key) => provider_request_with_key(
            provider,
            model_id,
            &[&request.system],
            &[turn],
            true,
            &[],
            key,
        )?,
        None => provider_request(
            provider,
            model_id,
            &[&request.system],
            &[turn],
            true,
            &[],
            None,
        )?,
    };
    apply_observer_cache(provider, model_id, &mut wire.body);
    Ok(wire)
}

pub(super) async fn observe(
    http: &RigHttp,
    main: &WireRequest,
    provider: WireKind,
    model_id: &str,
    request: ObserverTextRequest,
) -> Result<String, FactoryError> {
    let mut wire = build_request(provider, model_id, &request, None)?;
    wire.headers.clone_from(&main.headers);
    wire.path.clone_from(&main.path);
    let reply = Streamed {
        provider: http,
        kind: provider,
        observer: &NoObserver,
    }
    .reply(&wire)
    .await?;
    if !(200..300).contains(&reply.status) {
        return Err(FactoryError::new(format!(
            "observer provider returned HTTP {}",
            reply.status
        )));
    }
    let body = reply.body;
    let text = match provider {
        WireKind::OpenAi => super::openai::output_text(&body).map(str::to_owned),
        WireKind::Anthropic => Some(anthropic_content(&body)),
    };
    text.filter(|text| !text.is_empty())
        .ok_or_else(|| FactoryError::new("observer provider returned no text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request() -> ObserverTextRequest {
        ObserverTextRequest {
            system: "Static observer system instructions.".to_owned(),
            user_content: vec!["Observe this transcript.".to_owned()],
        }
    }

    #[test]
    fn observer_request_enables_anthropic_system_cache_control() {
        let wire = build_request(
            WireKind::Anthropic,
            "claude-sonnet-4-5",
            &sample_request(),
            Some("test-key"),
        )
        .unwrap();
        assert_eq!(
            wire.body["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
    }

    #[test]
    fn observer_request_sets_openai_prompt_cache_key_and_retention() {
        let wire = build_request(
            WireKind::OpenAi,
            "gpt-5.4",
            &sample_request(),
            Some("test-key"),
        )
        .unwrap();
        assert_eq!(wire.body["prompt_cache_key"], json!("scarlett:om-observer"));
        assert_eq!(wire.body["prompt_cache_retention"], json!("24h"));

        let wire_new = build_request(
            WireKind::OpenAi,
            "gpt-5.6",
            &sample_request(),
            Some("test-key"),
        )
        .unwrap();
        assert_eq!(
            wire_new.body["prompt_cache_key"],
            json!("scarlett:om-observer")
        );
        assert_eq!(
            wire_new.body["prompt_cache_options"],
            json!({"ttl": "12h"})
        );
    }
}
