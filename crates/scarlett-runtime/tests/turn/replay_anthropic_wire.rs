use std::error::Error;
use std::future::ready;

use rig_core::wire::Mode;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::turn_messages::{Message, Part, Role, ToolOutput, upsert};
use scarlett_runtime::turn::turn_tools::{
    Tool, ToolFuture, ToolHandler, ToolSet, tool_set as build_tool_set,
};
use scarlett_runtime::turn::turn_wire::{AnthropicWire, ModelConfig, TurnWire, build_request};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/anthropic_wire.json");
const CAPTURED_MAX_TOKENS: u64 = 128_000;
const CAPTURED_KEY: &str = "test-key";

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

fn tool_result_blocks(request: &scarlett_runtime::turn::provider::WireRequest) -> Vec<Value> {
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

fn request_for(
    history: &[Message],
) -> Result<scarlett_runtime::turn::provider::WireRequest, Box<dyn Error>> {
    let config = ModelConfig {
        model: "claude-sonnet-4-5".to_owned(),
        max_tokens: CAPTURED_MAX_TOKENS,
        instructions: None,
        api_key: Some(CAPTURED_KEY.to_owned()),
    };
    let tools = build_tool_set(Vec::new())?;
    Ok(build_request(
        &config,
        CAPTURED_KEY,
        "go",
        history,
        &tools,
        Mode::Unary,
    )?)
}

fn block_summary(request: &scarlett_runtime::turn::provider::WireRequest) -> Vec<String> {
    request.body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .map(|block| match block["type"].as_str() {
            Some("tool_use") => format!("tool_use:{}", block["id"].as_str().unwrap_or("")),
            Some("tool_result") => format!(
                "tool_result:{}:{}",
                block["tool_use_id"].as_str().unwrap_or(""),
                block["content"].as_str().unwrap_or("")
            ),
            Some("text") => format!("text:{}", block["text"].as_str().unwrap_or("")),
            other => format!("other:{other:?}"),
        })
        .collect()
}

fn text(role: Role, body: &str) -> Message {
    Message {
        role,
        parts: vec![Part::Text(body.to_owned())],
    }
}

#[test]
fn repeated_first_tool_id_in_a_later_exchange_keeps_the_earlier_exchange() -> TestResult {
    let mut history = Vec::new();
    for message in tool_batch(vec![("toolu_a", ToolOutput::Json(json!("one")))]) {
        upsert(&mut history, message);
    }
    for message in tool_batch(vec![
        ("toolu_a", ToolOutput::Json(json!("two"))),
        ("toolu_z", ToolOutput::Json(json!("zed"))),
    ]) {
        upsert(&mut history, message);
    }
    assert_eq!(history.len(), 4);
    assert_eq!(
        block_summary(&request_for(&history)?),
        vec![
            "text:go",
            "tool_use:toolu_a",
            "tool_result:toolu_a:\"one\"",
            "tool_use:toolu_a",
            "tool_use:toolu_z",
            "tool_result:toolu_a:\"two\"",
            "tool_result:toolu_z:\"zed\"",
        ]
    );
    Ok(())
}

#[test]
fn identical_exchange_recurring_later_is_kept_in_order() -> TestResult {
    let config = ModelConfig {
        model: "claude-sonnet-4-5".to_owned(),
        max_tokens: CAPTURED_MAX_TOKENS,
        instructions: None,
        api_key: Some(CAPTURED_KEY.to_owned()),
    };
    let wire = AnthropicWire {
        config: &config,
        api_key: CAPTURED_KEY,
        prompt: "go",
    };
    let tools = build_tool_set(Vec::new())?;
    let mut history = Vec::new();
    for _ in 0..2 {
        let request = wire.request(&history, &tools)?;
        let reply = json!({
            "content": [{"type": "tool_use", "id": "toolu_a", "name": "lookup", "input": {}}],
            "stop_reason": "tool_use",
        });
        let step = wire.read(&reply)?;
        wire.record_step(&mut history, &request, &reply, step);
        let [_, tool] = tool_batch(vec![("toolu_a", ToolOutput::Json(json!("same")))]);
        wire.record_results(&mut history, tool.parts);
    }
    assert_eq!(history.len(), 4);
    assert_eq!(
        block_summary(&wire.request(&history, &tools)?),
        vec![
            "text:go",
            "tool_use:toolu_a",
            "tool_result:toolu_a:\"same\"",
            "tool_use:toolu_a",
            "tool_result:toolu_a:\"same\"",
        ]
    );
    Ok(())
}

#[test]
fn replaying_the_final_tool_message_replaces_it_instead_of_duplicating() -> TestResult {
    let mut history = Vec::new();
    for message in tool_batch(vec![("toolu_a", ToolOutput::Json(json!("old")))]) {
        upsert(&mut history, message);
    }
    for message in tool_batch(vec![("toolu_b", ToolOutput::Json(json!("keep")))]) {
        upsert(&mut history, message);
    }
    let [_, replayed_result] = tool_batch(vec![("toolu_b", ToolOutput::Json(json!("fresh")))]);
    upsert(&mut history, replayed_result);
    assert_eq!(history.len(), 4);
    assert_eq!(
        block_summary(&request_for(&history)?),
        vec![
            "text:go",
            "tool_use:toolu_a",
            "tool_result:toolu_a:\"old\"",
            "tool_use:toolu_b",
            "tool_result:toolu_b:\"fresh\"",
        ]
    );
    Ok(())
}

#[test]
fn messages_without_tool_ids_keep_order_and_dedup_only_identical_replay() -> TestResult {
    let mut history = Vec::new();
    upsert(&mut history, text(Role::Assistant, "first"));
    for message in tool_batch(vec![("toolu_a", ToolOutput::Json(json!("r")))]) {
        upsert(&mut history, message);
    }
    upsert(&mut history, text(Role::Assistant, "first"));
    upsert(&mut history, text(Role::Assistant, "first"));
    upsert(&mut history, text(Role::Assistant, "second"));
    assert_eq!(history.len(), 5);
    assert_eq!(
        block_summary(&request_for(&history)?),
        vec![
            "text:go",
            "text:first",
            "tool_use:toolu_a",
            "tool_result:toolu_a:\"r\"",
            "text:first",
            "text:second",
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
