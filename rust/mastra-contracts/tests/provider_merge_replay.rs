//! Replays `fetchProvidersFromGateways` from `@mastra/core` against the Rust merge.
//! Golden: `provider_merge_golden.json`, recorded from the original with the same gateways.

use mastra_contracts::provider_merge::{GatewayFetch, merge_gateway_fetches};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn object(value: Value) -> Result<Map<String, Value>, String> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("expected object, got {other}")),
    }
}

fn gateway(gateway_id: &str) -> GatewayFetch {
    GatewayFetch {
        gateway_id: gateway_id.to_owned(),
        enabled: true,
        providers: None,
        attachment: None,
        temperature: None,
        structured_output: None,
        reasoning: None,
    }
}

#[test]
fn merge_matches_original_registry_generator() -> TestResult {
    let mut models_dev = gateway("models.dev");
    models_dev.providers = Some(object(json!({
        "openai": { "name": "OpenAI", "models": ["gpt-4o", "gpt-4o-mini", "a-model"] },
        "moonshotai/x": { "name": "X", "models": ["m2", "m1"] },
    }))?);
    models_dev.attachment = Some(object(json!({ "openai": ["gpt-4o"], "ghost": false }))?);
    models_dev.temperature = Some(object(json!({ "moonshotai/x": { "m1": true } }))?);
    models_dev.structured_output = Some(object(json!({ "openai": 0 }))?);
    models_dev.reasoning = Some(object(
        json!({ "openai": { "gpt-4o": [{ "id": "low" }] } }),
    )?);

    let mut netlify = gateway("netlify");
    netlify.providers = Some(object(json!({
        "netlify": { "name": "Netlify", "models": ["z", "Z", "é", "e"] },
        "anthropic": { "name": "Anthropic", "models": ["claude-b", "claude-a"] },
    }))?);
    netlify.attachment = Some(object(json!({ "anthropic": [] }))?);

    let mut no_caps = gateway("no-caps");
    no_caps.providers = Some(object(
        json!({ "plain": { "name": "Plain", "models": ["p"] } }),
    )?);

    let mut disabled = gateway("disabled");
    disabled.enabled = false;
    disabled.providers = Some(object(
        json!({ "hidden": { "name": "H", "models": ["h"] } }),
    )?);

    let broken = gateway("broken");

    let merged = merge_gateway_fetches(vec![models_dev, netlify, no_caps, disabled, broken])?;

    let actual = json!({
        "providers": merged.providers,
        "models": merged.models,
        "attachmentCapabilities": merged.attachment,
        "temperatureCapabilities": merged.temperature,
        "structuredOutputCapabilities": merged.structured_output,
        "reasoningCapabilities": merged.reasoning,
        "failedGateways": merged.failed_gateways,
    });

    let golden: Value = serde_json::from_str(include_str!("provider_merge_golden.json"))?;
    let expected = golden.get("result").ok_or("golden missing result")?;

    assert_eq!(
        serde_json::to_string(&actual)?,
        serde_json::to_string(expected)?
    );
    Ok(())
}
