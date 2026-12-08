//! Replays `fixtures/anthropic_wire.json`, captured from `@ai-sdk/anthropic`
//! (the pinned provider layer the original Mastra agent calls) against a stub
//! Anthropic server. Each case's `input` is fed to `build_request`; the
//! resulting path, headers and body must equal the captured request exactly.

use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::turn_tools::{Tool, ToolHandler, ToolSet};
use factory_turn::turn_wire::{ModelConfig, build_request};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/anthropic_wire.json");
/// The captured model's default output limit (`max_tokens` on every request).
const CAPTURED_MAX_TOKENS: u64 = 128_000;
const CAPTURED_KEY: &str = "test-key";

/// The capture's tool handlers are never invoked; only the wire shape matters.
struct Unused;

impl ToolHandler for Unused {
    fn call(&self, _input: &Value) -> Result<Value, FactoryError> {
        Err(FactoryError::new("handler not part of the wire replay"))
    }
}

fn tool_set(case: &Value) -> Result<ToolSet, Box<dyn Error>> {
    let mut tools = Vec::new();
    for tool in case["input"]["tools"].as_array().into_iter().flatten() {
        tools.push(Tool {
            name: tool["name"].as_str().ok_or("tool without name")?.to_owned(),
            description: tool["description"].as_str().unwrap_or_default().to_owned(),
            input_schema: tool["inputSchema"].clone(),
            handler: Box::new(Unused),
        });
    }
    Ok(ToolSet::new(tools))
}

fn replay_case(case: &Value) -> TestResult {
    let name = case["name"].as_str().unwrap_or_default();
    let input = &case["input"];
    let config = ModelConfig {
        model: input["model"].as_str().unwrap_or_default().to_owned(),
        max_tokens: CAPTURED_MAX_TOKENS,
        instructions: input["instructions"].as_str().map(str::to_owned),
        api_key: Some(CAPTURED_KEY.to_owned()),
    };
    let prompt = input["prompt"].as_str().unwrap_or_default();
    let tools = tool_set(case)?;
    let request = build_request(&config, CAPTURED_KEY, prompt, &[], &tools)?;
    let actual = json!({
        "path": request.path,
        "headers": request.headers,
        "body": request.body,
    });
    assert_eq!(actual, case["request"], "wire request {name}");
    Ok(())
}

#[test]
fn replays_every_captured_anthropic_request() -> TestResult {
    let cases: serde_json::Map<String, Value> = serde_json::from_str(FIXTURE)?;
    assert!(!cases.is_empty(), "fixture must hold cases");
    for (name, case) in &cases {
        let mut case = case.clone();
        case["name"] = json!(name);
        replay_case(&case)?;
    }
    Ok(())
}
