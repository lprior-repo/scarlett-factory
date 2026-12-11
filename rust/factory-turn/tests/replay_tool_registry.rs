//! Replays `fixtures/tool_registry_original.json`, recorded from the original
//! Factory agent in a run where the model really calls tools: an active `read`
//! that succeeds, a `read` that fails, a call to a registered tool that is not
//! in the turn's `activeTools`, and a call to a name nothing registers. The
//! Rust registry drives the turn; the requests it sends and the outcome must
//! equal the recording.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use factory_turn::FactoryError;
use factory_turn::provider::{AsyncProvider, ProviderReply, WireRequest};
use factory_turn::turn_loop::{Unrestricted, drive_turn, outcome_json};
use factory_turn::turn_registry::Registry;
use factory_turn::turn_tools::{Tool, ToolFuture, ToolHandler};
use factory_turn::turn_wire::ModelConfig;
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/tool_registry_original.json");
/// Stands in for the scratch workspace path; the fixture carries it normalized.
const WORKSPACE_TOKEN: &str = "<workspace>";

/// Serves the recorded provider steps in order and records each request.
struct ScriptedProvider {
    steps: Vec<Value>,
    sent: Mutex<Vec<WireRequest>>,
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
                "model": "claude-sonnet-4-5",
                "content": step["content"],
                "stop_reason": step["stop"],
                "stop_sequence": null,
                "usage": {"input_tokens": 3, "output_tokens": 2},
            }),
            raw: String::new(),
        })
    }
}

/// A scratch directory, removed when the test ends.
struct Workspace(PathBuf);

impl Workspace {
    fn create() -> Result<Self, Box<dyn Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!(
            "factory-turn-registry-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root)?;
        Ok(Self(root))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The original's `read`: the file's text, or Node's error text for a missing file.
struct ReadFile(PathBuf);

impl ToolHandler for ReadFile {
    fn call(&self, input: Value) -> ToolFuture {
        let root = self.0.clone();
        Box::pin(async move {
            let path = root.join(relative_path(&input)?);
            match fs::read_to_string(&path) {
                Ok(content) => Ok(json!({"content": content})),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Err(FactoryError::new(format!(
                        "ENOENT: no such file or directory, open '{}'",
                        path.display()
                    )))
                }
                Err(error) => Err(FactoryError::new(error.to_string())),
            }
        })
    }
}

/// A handler the recorded run must never reach. Counting calls lets the test
/// prove it stayed unreached.
struct Unreached {
    message: &'static str,
    calls: Arc<AtomicUsize>,
}

impl ToolHandler for Unreached {
    fn call(&self, _input: Value) -> ToolFuture {
        let calls = Arc::clone(&self.calls);
        let message = self.message;
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(FactoryError::new(message))
        })
    }
}

fn relative_path(input: &Value) -> Result<&str, FactoryError> {
    input["path"]
        .as_str()
        .ok_or_else(|| FactoryError::new("path must be a string"))
}

fn handler_for(
    name: &str,
    workspace: &Path,
    unreached: &Arc<AtomicUsize>,
) -> Result<Box<dyn ToolHandler>, Box<dyn Error>> {
    Ok(match name {
        "read" => Box::new(ReadFile(workspace.to_path_buf())),
        "factory_list_work_items" => Box::new(Unreached {
            message: "factory_list_work_items is not ported to Rust yet",
            calls: Arc::clone(unreached),
        }),
        "write_file" => Box::new(Unreached {
            message: "write_file must not run in this scenario",
            calls: Arc::clone(unreached),
        }),
        other => return Err(format!("no handler for {other}").into()),
    })
}

/// The JSON with every object's keys sorted, so two bodies compare byte for byte.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sorted(value)))
                    .collect::<Map<String, Value>>(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

#[test]
fn registry_turn_sends_the_recorded_requests_and_outcome() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let scenario = &fixture["scenario"];
    let workspace = Workspace::create()?;
    fs::write(workspace.0.join("notes.txt"), "alpha\nbeta\n")?;
    let unreached = Arc::new(AtomicUsize::new(0));

    let mut tools = Vec::new();
    for definition in scenario["tools"].as_array().into_iter().flatten() {
        let name = definition["name"].as_str().ok_or("tool without name")?;
        tools.push(Tool {
            name: name.to_owned(),
            description: definition["description"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            input_schema: definition["input_schema"].clone(),
            handler: handler_for(name, &workspace.0, &unreached)?,
        });
    }
    let active: Vec<String> = scenario["activeTools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect();
    let turn = Registry::new(tools)?.for_turn(Some(active.as_slice()))?;

    let provider = ScriptedProvider {
        steps: scenario["script"].as_array().cloned().unwrap_or_default(),
        sent: Mutex::new(Vec::new()),
    };
    let config = ModelConfig {
        model: scenario["model"].as_str().ok_or("model")?.to_owned(),
        max_tokens: scenario["maxTokens"].as_u64().ok_or("maxTokens")?,
        instructions: scenario["instructions"].as_str().map(str::to_owned),
        api_key: Some("test-key".to_owned()),
    };
    let prompt = scenario["prompt"].as_str().unwrap_or_default();
    let result = futures_executor::block_on(drive_turn(
        &provider,
        &Unrestricted,
        &Unrestricted,
        &config,
        prompt,
        &turn,
    ));

    let sent = provider
        .sent
        .lock()
        .map_err(|_| "request log poisoned")?
        .clone();
    let recorded = fixture["requests"].as_array().ok_or("requests")?;
    assert_eq!(sent.len(), recorded.len(), "request count");
    let root = workspace.0.to_str().ok_or("workspace path is not UTF-8")?;
    for (index, (got, want)) in sent.iter().zip(recorded).enumerate() {
        assert_eq!(
            want["path"].as_str(),
            Some(got.path.as_str()),
            "request {index} path"
        );
        let body = serde_json::to_string(&sorted(&got.body))?.replace(root, WORKSPACE_TOKEN);
        let expected = serde_json::to_string(&sorted(&want["body"]))?;
        assert_eq!(body, expected, "request {index} body");
    }

    let outcome = outcome_json(&result)?;
    let expected = &fixture["outcome"];
    assert_eq!(outcome["ok"], json!(true), "turn finished");
    assert_eq!(outcome["text"], expected["text"], "final text");
    assert_eq!(
        outcome["finishReason"], expected["finishReason"],
        "finish reason"
    );
    assert_eq!(outcome["steps"], expected["steps"], "steps");

    assert_eq!(
        unreached.load(Ordering::SeqCst),
        0,
        "unreached handlers must not run"
    );
    let written = fixture["effects"]["xWritten"]
        .as_bool()
        .ok_or("effects.xWritten")?;
    assert_eq!(workspace.0.join("x.txt").exists(), written, "x.txt written");
    Ok(())
}
