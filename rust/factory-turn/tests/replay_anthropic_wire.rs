//! Replays `fixtures/anthropic_wire.json`, captured from `@ai-sdk/anthropic`
//! (the pinned provider layer the original Mastra agent calls) against a stub
//! Anthropic server. Each case's `input` is fed to `build_request`; the
//! resulting path, headers and body must equal the captured request exactly.

use std::error::Error;
use std::future::ready;

use factory_turn::FactoryError;
use factory_turn::turn_messages::{Message, Part, Role, ToolOutput, upsert};
use factory_turn::turn_tools::{
    Tool, ToolFuture, ToolHandler, ToolSet, tool_set as build_tool_set,
};
use factory_turn::turn_wire::{ModelConfig, build_request};
use rig_core::wire::Mode;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/anthropic_wire.json");
/// The captured model's default output limit (`max_tokens` on every request).
const CAPTURED_MAX_TOKENS: u64 = 128_000;
const CAPTURED_KEY: &str = "test-key";

/// The capture's tool handlers are never invoked; only the wire shape matters.
struct Unused;

impl ToolHandler for Unused {
    fn call(&self, _input: Value) -> ToolFuture {
        Box::pin(ready(Err(FactoryError::new(
            "handler not part of the wire replay",
        ))))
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
    Ok(build_tool_set(tools)?)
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
    let request = build_request(&config, CAPTURED_KEY, prompt, &[], &tools, Mode::Unary)?;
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

/// One assistant step calling `calls`, then a tool message answering them.
fn tool_batch(calls: Vec<(&str, ToolOutput)>) -> [Message; 2] {
    let assistant = Message {
        role: Role::Assistant,
        parts: calls
            .iter()
            .map(|(id, _)| Part::ToolCall {
                id: (*id).to_owned(),
                name: "lookup".to_owned(),
                input: json!({}),
            })
            .collect(),
    };
    let tool = Message {
        role: Role::Tool,
        parts: calls
            .into_iter()
            .map(|(id, output)| Part::ToolResult {
                id: id.to_owned(),
                name: "lookup".to_owned(),
                input: json!({}),
                output,
            })
            .collect(),
    };
    [assistant, tool]
}

fn tool_result_blocks(request: &factory_turn::provider::WireRequest) -> Vec<Value> {
    request.body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .cloned()
        .collect()
}

/// `toolu_b` is not the leading id of either batch, so `upsert` keeps both
/// batches and the id appears twice with different results.
#[test]
fn reused_tool_use_id_keeps_each_result_in_order() -> TestResult {
    let config = ModelConfig {
        model: "claude-sonnet-4-5".to_owned(),
        max_tokens: CAPTURED_MAX_TOKENS,
        instructions: None,
        api_key: Some(CAPTURED_KEY.to_owned()),
    };
    let mut history = Vec::new();
    for message in tool_batch(vec![
        ("toolu_a", ToolOutput::Json(json!({"n": 1}))),
        ("toolu_b", ToolOutput::Json(json!("first"))),
    ]) {
        upsert(&mut history, message);
    }
    for message in tool_batch(vec![
        ("toolu_c", ToolOutput::Json(json!("third"))),
        ("toolu_b", ToolOutput::ErrorText("boom".to_owned())),
    ]) {
        upsert(&mut history, message);
    }
    assert_eq!(history.len(), 4, "upsert must keep both batches");
    let tools = build_tool_set(Vec::new())?;
    let request = build_request(&config, CAPTURED_KEY, "go", &history, &tools, Mode::Unary)?;
    assert_eq!(
        tool_result_blocks(&request),
        vec![
            json!({"type": "tool_result", "tool_use_id": "toolu_a", "content": "{\"n\":1}"}),
            json!({"type": "tool_result", "tool_use_id": "toolu_b", "content": "\"first\""}),
            json!({"type": "tool_result", "tool_use_id": "toolu_c", "content": "\"third\""}),
            json!({
                "type": "tool_result",
                "tool_use_id": "toolu_b",
                "content": "boom",
                "is_error": true,
            }),
        ]
    );
    Ok(())
}

#[test]
fn whitespace_only_prompt_is_sent_byte_exact() -> TestResult {
    let config = ModelConfig {
        model: "claude-sonnet-4-5".to_owned(),
        max_tokens: CAPTURED_MAX_TOKENS,
        instructions: None,
        api_key: Some(CAPTURED_KEY.to_owned()),
    };
    let tools = build_tool_set(Vec::new())?;
    let request = build_request(&config, CAPTURED_KEY, "  \n", &[], &tools, Mode::Unary)?;
    assert_eq!(
        request.body["messages"][0],
        json!({"role": "user", "content": [{"type": "text", "text": "  \n"}]}),
    );
    Ok(())
}
