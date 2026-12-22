use std::error::Error;
use std::future::{Future, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::provider::{AsyncProvider, ProviderReply, WireRequest};
use scarlett_runtime::turn::turn_loop::{
    Authorization, Resume, ToolAuthorizer, Unrestricted, drive_turn, resume_turn,
};
use scarlett_runtime::turn::turn_registry::{Registry, TurnTools};
use scarlett_runtime::turn::turn_tools::{Tool, ToolFuture, ToolHandler};
use scarlett_runtime::turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

struct ScriptedAsync {
    steps: Vec<Value>,
    next: AtomicUsize,
    sent: Mutex<Vec<Value>>,
}

impl ScriptedAsync {
    fn new(steps: Vec<Value>) -> Self {
        Self {
            steps,
            next: AtomicUsize::new(0),
            sent: Mutex::new(Vec::new()),
        }
    }

    fn reply(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        self.sent
            .lock()
            .map_err(|_| FactoryError::new("sent log poisoned"))?
            .push(request.body.clone());
        let index = self.next.fetch_add(1, Ordering::SeqCst);
        let step = self
            .steps
            .get(index)
            .ok_or_else(|| FactoryError::new("script has no step"))?;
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
        Ok(ProviderReply {
            status: 200,
            raw: body.to_string(),
            body,
        })
    }
}

impl AsyncProvider for ScriptedAsync {
    fn send(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send {
        ready(self.reply(request))
    }
}

struct Decide<F>(F);

impl<F: Fn(&str) -> Authorization> ToolAuthorizer for Decide<F> {
    fn authorize(&self, name: &str, _input: &Value) -> Authorization {
        (self.0)(name)
    }
}

struct Counting(Arc<AtomicUsize>);

impl ToolHandler for Counting {
    fn call(&self, input: Value) -> ToolFuture {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(ready(Ok(json!({"echoed": input["text"]}))))
    }
}

fn echo_tools(runs: &Arc<AtomicUsize>) -> Result<TurnTools, FactoryError> {
    Registry::new(vec![Tool {
        name: "echo".to_owned(),
        description: String::new(),
        input_schema: json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
        }),
        handler: Box::new(Counting(Arc::clone(runs))),
    }])?
    .for_turn(None)
}

fn config() -> ModelConfig {
    ModelConfig {
        model: "claude-test".to_owned(),
        max_tokens: 1024,
        instructions: None,
        api_key: Some("test-key".to_owned()),
    }
}

fn tool_step(id: &str, input: Value) -> Value {
    json!({
        "content": [{"type": "tool_use", "id": id, "name": "echo", "input": input}],
        "stop": "tool_use",
    })
}

fn text_step(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "stop": "end_turn"})
}

fn messages(body: &Value) -> &[Value] {
    body["messages"].as_array().map_or(&[], Vec::as_slice)
}

fn final_result(body: &Value) -> &Value {
    messages(body)
        .last()
        .map_or(&Value::Null, |message| &message["content"][0])
}

fn assistant_messages(body: &Value) -> usize {
    messages(body)
        .iter()
        .filter(|message| message["role"] == "assistant")
        .count()
}

#[tokio::test]
async fn approved_parked_call_runs_and_the_model_is_asked_again() -> TestResult {
    let runs = Arc::new(AtomicUsize::new(0));
    let tools = echo_tools(&runs)?;
    let config = config();
    let provider = ScriptedAsync::new(vec![
        tool_step("toolu_1", json!({"text": "hi"})),
        text_step("done"),
    ]);

    let parked = drive_turn(
        &provider,
        &Decide(|_: &str| Authorization::Park),
        &Unrestricted,
        &config,
        "go",
        &tools,
    )
    .await
    .map_err(|_| "first turn failed")?;
    assert!(
        parked
            .parked
            .as_ref()
            .is_some_and(|call| call.id == "toolu_1" && call.name == "echo"),
        "the echo call parks"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0, "a parked call does not run");

    let resume = Resume {
        transcript: parked.transcript,
        steps: parked.steps,
        step_records: parked.step_records,
        call_id: "toolu_1".to_owned(),
        decision: Authorization::Allow,
    };
    let done = resume_turn(
        &provider,
        &Decide(|_: &str| Authorization::Deny {
            reason: "asked again".to_owned(),
        }),
        &Unrestricted,
        &config,
        "go",
        &tools,
        resume,
    )
    .await
    .map_err(|_| "resumed turn failed")?;

    assert_eq!(done.text, "done");
    assert_eq!(done.steps, 2, "the parked step counts once");
    assert_eq!(done.usage().input_tokens, Some(6));
    assert_eq!(done.usage().output_tokens, Some(4));
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the approved call ran once");

    let sent = provider.sent.lock().map_err(|_| "sent log poisoned")?;
    let asked_again = &sent[1];
    assert_eq!(
        assistant_messages(asked_again),
        1,
        "the parked step is not sent twice"
    );
    let result = final_result(asked_again);
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert_eq!(
        result["content"], "{\"echoed\":\"hi\"}",
        "the model receives the approved tool's actual result"
    );
    Ok(())
}

#[tokio::test]
async fn a_park_on_the_last_allowed_step_keeps_the_original_budget_and_usage() -> TestResult {
    let runs = Arc::new(AtomicUsize::new(0));
    let tools = echo_tools(&runs)?;
    let config = config();
    let mut steps = (1..=9)
        .map(|step| tool_step(&format!("toolu_{step}"), json!({"text": "hi"})))
        .collect::<Vec<_>>();
    steps.push(text_step("unexpected extra call"));
    let provider = ScriptedAsync::new(steps);
    let authorization_count = Arc::new(AtomicUsize::new(0));
    let counted_authorization = Arc::clone(&authorization_count);

    let parked = drive_turn(
        &provider,
        &Decide(move |_: &str| {
            if counted_authorization.fetch_add(1, Ordering::SeqCst) == 4 {
                Authorization::Park
            } else {
                Authorization::Allow
            }
        }),
        &Unrestricted,
        &config,
        "go",
        &tools,
    )
    .await
    .map_err(|_| "first turn failed")?;

    assert_eq!(parked.steps, 5, "the call parks on the fifth model step");
    assert!(parked.parked.is_some());
    assert_eq!(parked.usage().input_tokens, Some(15));
    assert_eq!(parked.usage().output_tokens, Some(10));

    let resume = Resume {
        transcript: parked.transcript,
        steps: parked.steps,
        step_records: parked.step_records,
        call_id: "toolu_5".to_owned(),
        decision: Authorization::Allow,
    };
    let done = resume_turn(
        &provider,
        &Unrestricted,
        &Unrestricted,
        &config,
        "go",
        &tools,
        resume,
    )
    .await
    .map_err(|_| "resumed turn failed")?;

    assert_eq!(done.steps, 5, "resuming cannot exceed the original budget");
    assert_eq!(done.finish_reason, "tool-calls");
    assert_eq!(done.usage().input_tokens, Some(15));
    assert_eq!(done.usage().output_tokens, Some(10));
    assert_eq!(
        provider.next.load(Ordering::SeqCst),
        5,
        "no model calls remain"
    );
    assert_eq!(
        runs.load(Ordering::SeqCst),
        5,
        "the approved parked tool ran once"
    );
    Ok(())
}

#[tokio::test]
async fn declined_parked_call_never_runs_and_the_model_gets_the_denial() -> TestResult {
    let runs = Arc::new(AtomicUsize::new(0));
    let tools = echo_tools(&runs)?;
    let config = config();
    let provider = ScriptedAsync::new(vec![
        tool_step("toolu_1", json!({"text": "hi"})),
        text_step("ok"),
    ]);

    let parked = drive_turn(
        &provider,
        &Decide(|_: &str| Authorization::Park),
        &Unrestricted,
        &config,
        "go",
        &tools,
    )
    .await
    .map_err(|_| "first turn failed")?;

    let resume = Resume {
        transcript: parked.transcript,
        steps: parked.steps,
        step_records: parked.step_records,
        call_id: "toolu_1".to_owned(),
        decision: Authorization::Deny {
            reason: "not today".to_owned(),
        },
    };
    let done = resume_turn(
        &provider,
        &Decide(|_: &str| Authorization::Deny {
            reason: "asked again".to_owned(),
        }),
        &Unrestricted,
        &config,
        "go",
        &tools,
        resume,
    )
    .await
    .map_err(|_| "resumed turn failed")?;

    assert_eq!(done.text, "ok");
    assert_eq!(runs.load(Ordering::SeqCst), 0, "a declined call never runs");

    let sent = provider.sent.lock().map_err(|_| "sent log poisoned")?;
    let result = final_result(&sent[1]);
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert!(
        result.to_string().contains("not today"),
        "the model receives the denial reason"
    );
    Ok(())
}
