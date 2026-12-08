//! Replays `tests/fixtures/observe_activation.json`, recorded from the shipped `activate()` by
//! `tests/fixtures/gen_om_observe_activation.mjs` (`dist/src-CHDmfrJu.js:40130-40183`), against
//! the native trigger decision on the resolved Scarlett config.

use mastra_memory::om::message::OmMessage;
use mastra_om::observe_activation::{ActivationInput, decide};
use mastra_om::om_config::ResolvedOmConfig;
use mastra_om::reflect::Trigger;
use mastra_om::reflect::activation::ModelContext;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DUMP: &str = include_str!("fixtures/scarlett-factory-om-config.json");
const CASES: &str = include_str!("fixtures/observe_activation.json");

fn base_block() -> Result<Value, Box<dyn std::error::Error>> {
    let dump: Value = serde_json::from_str(DUMP)?;
    dump.get(0)
        .and_then(|entry| entry.get("observationalMemory"))
        .cloned()
        .ok_or_else(|| "dump has no observationalMemory block".into())
}

fn to_message(value: &Value) -> OmMessage {
    OmMessage {
        id: value["id"].as_str().unwrap_or_default().to_owned(),
        role: value["role"].as_str().unwrap_or_default().to_owned(),
        message_type: None,
        created_at_ms: value["createdAt"].as_i64(),
        content: value["content"].clone(),
    }
}

fn trigger_name(trigger: Option<Trigger>) -> Option<&'static str> {
    match trigger {
        Some(Trigger::Threshold) => Some("threshold"),
        Some(Trigger::ProviderChange) => Some("provider_change"),
        Some(Trigger::Ttl) => Some("ttl"),
        Some(Trigger::Manual) | None => None,
    }
}

#[test]
fn activation_decisions_match_the_shipped_activate() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(CASES)?;
    assert_eq!(cases.len(), 44);
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let mut block = base_block()?;
        let config = &case["config"];
        block["activateAfterIdle"] = config["activateAfterIdle"].clone();
        block["activateOnProviderChange"] = config["activateOnProviderChange"].clone();
        let resolved = ResolvedOmConfig::from_dump(&block)?;

        let messages: Vec<OmMessage> = case["messages"]
            .as_array()
            .map(|list| list.iter().map(to_message).collect())
            .unwrap_or_default();
        let actor = &case["actor"];
        let provider = actor["provider"].as_str();
        let model_id = actor["modelId"].as_str();
        let input = ActivationInput {
            config: &resolved,
            check_threshold: config["checkThreshold"].as_bool().unwrap_or(true),
            has_buffered_chunks: config["hasChunks"].as_bool().unwrap_or(false),
            actor: ModelContext {
                provider,
                model_id,
                openai_prompt_cache_retention: None,
            },
            messages: &messages,
            now_ms: case["now"].as_i64().unwrap_or_default(),
        };
        let status = &case["status"];
        let decided = decide(&input, || {
            (
                status["pendingTokens"].as_f64().unwrap_or(0.0),
                status["threshold"].as_f64().unwrap_or(0.0),
            )
        });
        let (trigger, threw) = match decided {
            Ok(trigger) => (trigger, false),
            Err(_) => (None, true),
        };

        let expected = &case["expected"];
        let expected_trigger = expected["triggeredBy"].as_str();
        assert_eq!(trigger_name(trigger), expected_trigger, "case: {name}");
        assert_eq!(
            trigger.is_some(),
            expected["activated"].as_bool().unwrap_or(false),
            "case: {name}"
        );
        assert_eq!(
            threw,
            expected["error"].as_bool().unwrap_or(false),
            "case: {name}"
        );
    }
    Ok(())
}
