//! Drives `drive_turn` over an async provider: a denied call never reaches its
//! handler and the model sees the reason, a cancelled turn stops before its
//! next model call, and each step's tool results reach the checkpoint.

use std::error::Error;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use factory_turn::FactoryError;
use factory_turn::provider::{AsyncProvider, ProviderReply, WireRequest};
use factory_turn::turn_loop::{
    Authorization, ParkedCall, RunLifecycle, ToolAuthorizer, TurnCall, TurnFailure, Unrestricted,
    drive_turn,
};
use factory_turn::turn_messages::{Message, Part, ToolOutput};
use factory_turn::turn_registry::{Registry, TurnTools};
use factory_turn::turn_tools::{Tool, ToolHandler};
use factory_turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// Serves scripted steps in order and records every request it was sent.
struct ScriptedProvider {
    steps: Vec<Value>,
    sent: Mutex<Vec<WireRequest>>,
}

impl ScriptedProvider {
    fn new(steps: Vec<Value>) -> Self {
        Self {
            steps,
            sent: Mutex::new(Vec::new()),
        }
    }

    fn sent(&self) -> Result<Vec<WireRequest>, FactoryError> {
        self.sent
            .lock()
            .map(|sent| sent.clone())
            .map_err(|_| FactoryError::new("request log poisoned"))
    }
}

impl AsyncProvider for ScriptedProvider {
    async fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let index = {
            let mut sent = self
                .sent
                .lock()
                .map_err(|_| FactoryError::new("request log poisoned"))?;
            sent.push(request.clone());
            sent.len() - 1
        };
        let step = self
            .steps
            .get(index)
            .ok_or_else(|| FactoryError::new("script has no step for this request"))?;
        Ok(ProviderReply {
            status: 200,
            body: json!({
                "id": "msg_x",
                "type": "message",
                "role": "assistant",
                "model": "claude-test",
                "content": step["content"],
                "stop_reason": step["stop"],
                "stop_sequence": null,
                "usage": {"input_tokens": 3, "output_tokens": 2},
            }),
        })
    }
}

/// Counts how often it runs, so a test can prove it did or did not.
struct CountingEcho {
    calls: AtomicUsize,
}

impl ToolHandler for CountingEcho {
    fn call(&self, input: &Value) -> Result<Value, FactoryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"echoed": input["text"]}))
    }
}

/// Lets a `'static` counter be boxed as a tool handler.
struct Shared(&'static CountingEcho);

impl ToolHandler for Shared {
    fn call(&self, input: &Value) -> Result<Value, FactoryError> {
        self.0.call(input)
    }
}

fn echo_tools(counter: &'static CountingEcho) -> Result<TurnTools, FactoryError> {
    Registry::new(vec![Tool {
        name: "echo".to_owned(),
        description: "echo".to_owned(),
        input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
        handler: Box::new(Shared(counter)),
    }])?
    .for_turn(None)
}

fn config() -> ModelConfig {
    ModelConfig {
        model: "claude-test".to_owned(),
        max_tokens: 128,
        instructions: None,
        api_key: Some("test-key".to_owned()),
    }
}

fn echo_then_text() -> Vec<Value> {
    vec![
        json!({
            "content": [{"type": "tool_use", "id": "tu_1", "name": "echo", "input": {"text": "a"}}],
            "stop": "tool_use",
        }),
        json!({
            "content": [{"type": "text", "text": "done"}],
            "stop": "end_turn",
        }),
    ]
}

struct DenyAll {
    reason: &'static str,
}

impl ToolAuthorizer for DenyAll {
    fn authorize(&self, _name: &str, _input: &Value) -> Authorization {
        Authorization::Deny {
            reason: self.reason.to_owned(),
        }
    }
}

/// Records checkpoints; when `cancel_on_checkpoint` is set, the first
/// checkpoint also cancels the turn.
#[derive(Default)]
struct Recorder {
    checkpoints: Mutex<Vec<(usize, usize)>>,
    cancel_on_checkpoint: bool,
    cancelled: AtomicBool,
}

impl RunLifecycle for Recorder {
    fn checkpoint(&self, steps: usize, messages: &[Message]) {
        if let Ok(mut log) = self.checkpoints.lock() {
            log.push((steps, messages.len()));
        }
        if self.cancel_on_checkpoint {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[test]
fn denied_call_never_runs_its_handler_and_the_model_sees_the_reason() -> TestResult {
    static COUNTER: CountingEcho = CountingEcho {
        calls: AtomicUsize::new(0),
    };
    let provider = ScriptedProvider::new(echo_then_text());
    let tools = echo_tools(&COUNTER)?;
    let authorizer = DenyAll {
        reason: "not allowed",
    };
    let output = futures_executor::block_on(drive_turn(
        &provider,
        &authorizer,
        &Unrestricted,
        &config(),
        TurnCall::new("hi", &tools),
    ))
    .map_err(|failure| format!("turn failed: {failure:?}"))?;

    assert_eq!(
        COUNTER.calls.load(Ordering::SeqCst),
        0,
        "handler must not run"
    );
    assert_eq!(output.text, "done");
    assert_eq!(output.steps, 2);
    let tool_message = output
        .transcript
        .iter()
        .find(|message| {
            message
                .parts
                .iter()
                .any(|part| matches!(part, Part::ToolResult { .. }))
        })
        .ok_or("no tool result recorded")?;
    let Part::ToolResult {
        output: recorded, ..
    } = &tool_message.parts[0]
    else {
        return Err("tool message does not start with a result".into());
    };
    assert_eq!(recorded, &ToolOutput::Denied("not allowed".to_owned()));

    let sent = provider.sent()?;
    let body = &sent.get(1).ok_or("no second request")?.body;
    let result_block = &body["messages"][2]["content"][0];
    assert_eq!(result_block["type"], "tool_result");
    assert_eq!(result_block["tool_use_id"], "tu_1");
    assert_eq!(result_block["content"], "not allowed");
    assert!(
        result_block.get("is_error").is_none(),
        "a denial is not an error result"
    );
    Ok(())
}

#[test]
fn allowed_call_runs_the_handler_and_checkpoints_each_step() -> TestResult {
    static COUNTER: CountingEcho = CountingEcho {
        calls: AtomicUsize::new(0),
    };
    let provider = ScriptedProvider::new(echo_then_text());
    let tools = echo_tools(&COUNTER)?;
    let recorder = Recorder::default();
    let output = futures_executor::block_on(drive_turn(
        &provider,
        &Unrestricted,
        &recorder,
        &config(),
        TurnCall::new("hi", &tools),
    ))
    .map_err(|failure| format!("turn failed: {failure:?}"))?;

    assert_eq!(COUNTER.calls.load(Ordering::SeqCst), 1);
    assert_eq!(output.steps, 2);
    let checkpoints = recorder
        .checkpoints
        .lock()
        .map_err(|_| "checkpoint log poisoned")?
        .clone();
    assert_eq!(
        checkpoints,
        vec![(1, 2)],
        "one checkpoint after the tool step"
    );
    Ok(())
}

#[test]
fn cancelled_turn_stops_before_its_next_model_call() -> TestResult {
    static COUNTER: CountingEcho = CountingEcho {
        calls: AtomicUsize::new(0),
    };
    let provider = ScriptedProvider::new(echo_then_text());
    let tools = echo_tools(&COUNTER)?;
    let recorder = Recorder {
        cancel_on_checkpoint: true,
        ..Recorder::default()
    };
    let result = futures_executor::block_on(drive_turn(
        &provider,
        &Unrestricted,
        &recorder,
        &config(),
        TurnCall::new("hi", &tools),
    ));

    assert_eq!(
        result,
        Err(TurnFailure::Other(FactoryError::new("turn was cancelled")))
    );
    assert_eq!(
        provider.sent()?.len(),
        1,
        "only the step before the checkpoint is sent"
    );
    assert_eq!(COUNTER.calls.load(Ordering::SeqCst), 1);
    Ok(())
}

/// Parks any call whose input text is "hold"; everything else is allowed.
struct ParkOnHold;

impl ToolAuthorizer for ParkOnHold {
    fn authorize(&self, _name: &str, input: &Value) -> Authorization {
        if input["text"] == "hold" {
            Authorization::Park
        } else {
            Authorization::Allow
        }
    }
}

#[test]
fn parked_call_stops_the_turn_before_any_call_in_its_step_runs() -> TestResult {
    static COUNTER: CountingEcho = CountingEcho {
        calls: AtomicUsize::new(0),
    };
    let provider = ScriptedProvider::new(vec![json!({
        "content": [
            {"type": "tool_use", "id": "tu_1", "name": "echo", "input": {"text": "a"}},
            {"type": "tool_use", "id": "tu_2", "name": "echo", "input": {"text": "hold"}},
        ],
        "stop": "tool_use",
    })]);
    let tools = echo_tools(&COUNTER)?;
    let output = futures_executor::block_on(drive_turn(
        &provider,
        &ParkOnHold,
        &Recorder::default(),
        &config(),
        TurnCall::new("hi", &tools),
    ))
    .map_err(|failure| format!("turn failed: {failure:?}"))?;

    assert_eq!(
        output.parked,
        Some(ParkedCall {
            id: "tu_2".to_owned(),
            name: "echo".to_owned(),
            input: json!({"text": "hold"}),
        })
    );
    assert_eq!(
        COUNTER.calls.load(Ordering::SeqCst),
        0,
        "the allowed call in the parked step must not run"
    );
    assert_eq!(provider.sent()?.len(), 1, "no model call follows a park");
    let has_result = output
        .transcript
        .iter()
        .flat_map(|message| &message.parts)
        .any(|part| matches!(part, Part::ToolResult { .. }));
    assert!(!has_result, "a parked step carries no tool results");
    Ok(())
}
