use std::error::Error;
use std::future::ready;
use std::sync::Mutex;

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::provider::{AsyncProvider, ProviderReply, WireRequest};
use scarlett_runtime::turn::turn_loop::{drive_turn, outcome_json, Unrestricted};
use scarlett_runtime::turn::turn_registry::{Registry, TurnTools};
use scarlett_runtime::turn::turn_tools::{Tool, ToolFuture, ToolHandler};
use scarlett_runtime::turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/turn_loop.json");
const CAPTURED_MAX_TOKENS: u64 = 128_000;

struct ScriptedProvider {
    steps: Vec<Value>,
    next: Mutex<usize>,
    sent: Mutex<Vec<Value>>,
}

impl AsyncProvider for ScriptedProvider {
    async fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        self.sent.lock().map_err(|_| FactoryError::new("sent lock poisoned"))?.push(json!({
            "path": request.path,
            "headers": request.headers,
            "body": request.body,
        }));
        let mut next = self.next.lock().map_err(|_| FactoryError::new("script lock poisoned"))?;
        let index = *next;
        *next += 1;
        let step = self
            .steps
            .get(index.min(self.steps.len().saturating_sub(1)))
            .ok_or_else(|| FactoryError::new("script has no steps"))?;
        Ok(scripted_reply(step))
    }
}

fn scripted_reply(step: &Value) -> ProviderReply {
    if let Some(status) = step.get("status").and_then(Value::as_u64) {
        return ProviderReply {
            status: u16::try_from(status).unwrap_or(u16::MAX),
            body: step["body"].clone(),
            raw: step["body"].to_string(),
        };
    }
    let body = json!({
            "id": "msg_x",
            "type": "message",
            "role": "assistant",
            "model": "claude-test",
            "content": step["content"],
            "stop_reason": step["stop"],
            "stop_sequence": null,
            "usage": {"input_tokens": 3, "output_tokens": 2},
    });
    ProviderReply {
        status: 200,
        raw: body.to_string(),
        body,
    }
}

struct Echo;

impl ToolHandler for Echo {
    fn call(&self, input: Value) -> ToolFuture {
        Box::pin(ready(Ok(json!({"echoed": input["text"]}))))
    }
}

struct Boom;

impl ToolHandler for Boom {
    fn call(&self, _input: Value) -> ToolFuture {
        Box::pin(ready(Err(FactoryError::new("kaboom"))))
    }
}

struct Empty;

impl ToolHandler for Empty {
    fn call(&self, _input: Value) -> ToolFuture {
        Box::pin(ready(Ok(json!({}))))
    }
}

fn handler_for(name: &str) -> Result<Box<dyn ToolHandler>, Box<dyn Error>> {
    match name {
        "echo" => Ok(Box::new(Echo)),
        "boom" => Ok(Box::new(Boom)),
        "other" => Ok(Box::new(Empty)),
        other => Err(format!("no handler mirrors captured tool {other}").into()),
    }
}

fn captured_schema(case: &Value, name: &str) -> Result<Value, Box<dyn Error>> {
    let tools = case["requests"][0]["body"]["tools"]
        .as_array()
        .ok_or("captured request has no tools")?;
    tools
        .iter()
        .find(|tool| tool["name"] == name)
        .map(|tool| tool["input_schema"].clone())
        .ok_or_else(|| format!("no captured schema for {name}").into())
}

fn tool_set(case: &Value) -> Result<TurnTools, Box<dyn Error>> {
    let mut tools = Vec::new();
    for tool in case["input"]["tools"].as_array().into_iter().flatten() {
        let name = tool["name"].as_str().ok_or("tool without name")?;
        tools.push(Tool {
            name: name.to_owned(),
            description: tool["description"].as_str().unwrap_or_default().to_owned(),
            input_schema: captured_schema(case, name)?,
            handler: handler_for(name)?,
        });
    }
    Ok(Registry::new(tools)?.for_turn(None)?)
}

fn model_config(case: &Value) -> ModelConfig {
    let input = &case["input"];
    ModelConfig {
        model: input["model"].as_str().unwrap_or_default().to_owned(),
        max_tokens: CAPTURED_MAX_TOKENS,
        instructions: input["instructions"].as_str().map(str::to_owned),
        api_key: (!input["missingKey"].as_bool().unwrap_or(false)).then(|| "test-key".to_owned()),
    }
}

async fn replay_case(case: &Value) -> Result<(), Box<dyn Error>> {
    let name = case["name"].as_str().unwrap_or_default();
    let provider = ScriptedProvider {
        steps: case["input"]["script"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
        next: Mutex::new(0),
        sent: Mutex::new(Vec::new()),
    };
    let tools = tool_set(case)?;
    let prompt = case["input"]["prompt"].as_str().unwrap_or_default();
    let result = drive_turn(
        &provider,
        &Unrestricted,
        &Unrestricted,
        &model_config(case),
        prompt,
        &tools,
    )
    .await;
    let sent = provider.sent.lock().map_err(|_| "sent lock poisoned")?.clone();
    assert_eq!(Value::Array(sent), case["requests"], "wire requests {name}");
    check_outcome(name, &outcome_json(&result)?, &case["outcome"])
}

fn check_outcome(name: &str, actual: &Value, expected: &Value) -> Result<(), Box<dyn Error>> {
    if expected["ok"] == json!(true) {
        assert_eq!(actual, expected, "outcome {name}");
        return Ok(());
    }
    for (key, value) in expected.as_object().ok_or("outcome object")? {
        assert_eq!(&actual[key], value, "outcome {name}.{key}");
    }
    Ok(())
}

#[tokio::test]
async fn replays_every_captured_turn() -> TestResult {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE)?;
    assert!(!cases.is_empty(), "fixture must hold cases");
    for case in &cases {
        replay_case(case).await?;
    }
    Ok(())
}
