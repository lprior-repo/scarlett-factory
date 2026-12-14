#![cfg_attr(test, allow(clippy::panic))]

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use rig_core::catalog::ModelFacts;
use rig_core::completion::CompletionRequest;
use rig_core::completion::message::ToolChoice;
use rig_core::completion::{Effort, GenerationOptions, Reasoning};
use rig_core::prelude::{Message, ProviderError, Tool};
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::openai::OpenAIConfig;
use rig_core::providers::openai::extension::{OpenAiOptions, ReasoningSummary};
use rig_core::tool::{ToolContext, decode_args, tool_definition};
use serde_json::{Value, json};

use factory_sandbox::AllowedRoots;
use factory_turn::FactoryError;
use factory_turn::controller_chat::CancelFlag;
use factory_turn::controller_turn::ToolRunner;
use factory_turn::sandbox_tool_runner::{RUN_CARGO_TEST, SandboxToolRunner};

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunCargoTestArgs {
    pub package: String,
    pub filter: Option<String>,
}

pub struct RunCargoTestTool {
    runner: Arc<Mutex<SandboxToolRunner>>,
}

impl RunCargoTestTool {
    pub fn new(runner: SandboxToolRunner) -> Self {
        Self {
            runner: Arc::new(Mutex::new(runner)),
        }
    }
}

impl Tool for RunCargoTestTool {
    const NAME: &'static str = RUN_CARGO_TEST;

    type Args = RunCargoTestArgs;
    type Output = Value;
    type Error = FactoryError;

    fn description(&self) -> String {
        "Run cargo test for one package inside the locked build sandbox. \
         Sandbox paths come from the runner configuration, never from the arguments."
            .to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "package": {
                    "type": "string",
                    "description": "Cargo package name whose tests run in the sandbox"
                },
                "filter": {
                    "type": ["string", "null"],
                    "description": "Optional test name filter passed to cargo test"
                }
            },
            "required": ["package"]
        })
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        {
            let encoded = serde_json::to_value(&args)
                .map_err(|error| FactoryError::new(error.to_string()))?;
            let runner = Arc::clone(&self.runner);
            tokio::task::spawn_blocking(move || {
                let mut guard = runner
                    .lock()
                    .map_err(|_| FactoryError::new("sandbox runner lock poisoned".to_owned()))?;
                guard.run(Self::NAME, &encoded)
            })
            .await
            .map_err(|error| FactoryError::new(format!("sandbox task failed: {error}")))?
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum RigSmokeError {
    #[error("sandbox configuration: {0}")]
    Config(#[from] FactoryError),
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("the model made no run_cargo_test tool call")]
    NoToolCall,
    #[error("tool arguments were rejected: {0}")]
    BadArgs(#[from] serde_json::Error),
    #[error("tool call failed: {0}")]
    Tool(FactoryError),
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct SmokeReceipt {
    pub tool: &'static str,
    pub args: Value,
    pub filter: Option<String>,
    pub outcome: Value,
}

fn env_or(key: &str, default: &str) -> String {
    match std::env::var(key) {
        Ok(value) if !value.is_empty() => value,
        _ => default.to_owned(),
    }
}

pub async fn smoke(
    worktree: PathBuf,
    temp: PathBuf,
    package: String,
    filter: Option<String>,
) -> Result<SmokeReceipt, RigSmokeError> {
    let roots = AllowedRoots { worktree, temp };
    let runner = SandboxToolRunner::new(roots)?;
    let tool = RunCargoTestTool::new(runner);
    let api_key = env_or("SCARLETT_RIG_API_KEY", "scarlett");
    let base_url = env_or("SCARLETT_RIG_BASE_URL", "http://127.0.0.1:11001/v1");
    let model_name = env_or("SCARLETT_RIG_MODEL", "qwen4-35b-a3b");
    let client = OpenAIConfig::new(api_key).with_base_url(base_url).client();
    let model = client.chat(model_name);
    let prompt = match &filter {
        Some(filter) => format!(
            "Call run_cargo_test now to run cargo test for package {package} \
             inside the locked build sandbox. Pass package={package} and \
             filter={filter:?} so only matching tests run."
        ),
        None => format!(
            "Call run_cargo_test now to run cargo test for package {package} \
             inside the locked build sandbox. Pass the package argument; \
             add a filter only to narrow the tests that run."
        ),
    };
    let request = CompletionRequest::new(Message::user(prompt))
        .tool(tool_definition(&tool))
        .tool_choice(ToolChoice::Required);
    let response = model.call(request).await?;
    let call = response
        .tool_calls()
        .find(|call| call.function.name == RUN_CARGO_TEST)
        .ok_or(RigSmokeError::NoToolCall)?;
    let args = call.function.arguments_value();
    let mut decoded = decode_args::<RunCargoTestArgs>(&args)?;
    if decoded.filter.is_none() {
        decoded.filter = filter;
    }
    let applied_filter = decoded.filter.clone();
    let mut context = ToolContext::new();
    let outcome = tool
        .call(&mut context, decoded)
        .await
        .map_err(RigSmokeError::Tool)?;
    Ok(SmokeReceipt {
        tool: RUN_CARGO_TEST,
        args,
        filter: applied_filter,
        outcome,
    })
}

use std::collections::HashMap;
use std::collections::VecDeque;

use factory_turn::controller_chat::{ChatProvider, ChatReply};
use factory_turn::provider_endpoint::WireEndpoint;
use factory_turn::turn_wire::WireKind;
use rig_core::completion::ToolDefinition;
use rig_core::completion::message::{
    AssistantContent, AssistantMessage, CallId, ToolCall, ToolFunction, ToolName,
};
use rig_core::streaming::{Item, PartKind, StreamEvent};

pub struct RigChatProvider {
    base_url: String,
    api_key: String,
    route: RigChatRoute,
}

enum RigChatRoute {
    Chat,
    Selected {
        kind: WireKind,
        thinking: Option<String>,
    },
}

impl RigChatProvider {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, FactoryError> {
        if base_url.trim().is_empty() {
            return Err(FactoryError::new(
                "rig chat provider has no base URL".to_owned(),
            ));
        }
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: api_key.to_owned(),
            route: RigChatRoute::Chat,
        })
    }

    pub fn selected(
        kind: WireKind,
        api_key: &str,
        thinking: Option<&str>,
    ) -> Result<Self, FactoryError> {
        Ok(Self {
            base_url: kind.configured_base()?,
            api_key: api_key.to_owned(),
            route: RigChatRoute::Selected {
                kind,
                thinking: thinking.map(str::to_owned),
            },
        })
    }
}

impl ChatProvider for RigChatProvider {
    fn stream(
        &self,
        body: &serde_json::Value,
        cancel: &CancelFlag,
    ) -> Result<ChatReply, FactoryError> {
        let request = rig_request(body)?;
        let model_name = body
            .get("model")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("chat request has no model".to_owned()))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FactoryError::new(format!("rig runtime failed: {error}")))?;
        let streamed = match &self.route {
            RigChatRoute::Chat => OpenAIConfig::new(self.api_key.clone())
                .with_base_url(self.base_url.clone())
                .client()
                .chat(model_name)
                .stream(request),
            RigChatRoute::Selected {
                kind: WireKind::OpenAi,
                thinking,
            } => {
                let request = openai_session_request(request, model_name, thinking.as_deref());
                OpenAIConfig::new(self.api_key.clone())
                    .with_base_url(self.base_url.clone())
                    .client()
                    .responses(model_name)
                    .stream(request)
            }
            RigChatRoute::Selected {
                kind: WireKind::Anthropic,
                thinking,
            } => {
                let request = anthropic_session_request(request, model_name, thinking.as_deref());
                AnthropicConfig::new(self.api_key.clone())
                    .with_base_url(&self.base_url)
                    .client()
                    .completion(model_name)
                    .stream(request)
            }
        }
        .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(ChatReply::Stream(Box::new(RigChatStream {
            runtime,
            streamed,
            pending: VecDeque::new(),
            parts: HashMap::new(),
            cancel: Arc::clone(cancel),
            cancelled: false,
        })))
    }
}

fn anthropic_session_request(
    request: CompletionRequest,
    model: &str,
    thinking: Option<&str>,
) -> CompletionRequest {
    let Some(level) = thinking else {
        return request;
    };
    let facts = ModelFacts::default();
    let spec = facts.for_model("anthropic", model);
    let option = match spec.map(|s| &s.reasoning) {
        Some(support) if !support.supported() => return request,
        Some(support)
            if support.budget().is_some() && support.levels().is_some_and(<[_]>::is_empty) =>
        {
            let tokens = match level {
                "low" => 4096,
                "medium" => 8192,
                "high" => 16384,
                "xhigh" | "max" => 24576,
                _ => return request,
            };
            Reasoning::Budget { tokens }
        }
        _ => match reasoning(level) {
            Some(value) => value,
            None => return request,
        },
    };
    request.options(GenerationOptions::new().reasoning(option))
}

fn openai_session_request(
    request: CompletionRequest,
    model_name: &str,
    thinking: Option<&str>,
) -> CompletionRequest {
    if !model_name.starts_with("gpt-5") {
        return request;
    }
    let Some(value) = thinking.and_then(reasoning) else {
        return request;
    };
    let request = request.options(GenerationOptions::new().reasoning(value));
    if thinking == Some("high") {
        request.provider_option(OpenAiOptions::new().reasoning_summary(ReasoningSummary::Detailed))
    } else {
        request
    }
}

fn reasoning(level: &str) -> Option<Reasoning> {
    Some(match level {
        "low" => Reasoning::Effort(Effort::Low),
        "medium" => Reasoning::Effort(Effort::Medium),
        "high" => Reasoning::Effort(Effort::High),
        "xhigh" => Reasoning::Effort(Effort::XHigh),
        "max" => Reasoning::Effort(Effort::Max),
        _ => return None,
    })
}

struct RigChatStream {
    runtime: tokio::runtime::Runtime,
    streamed: rig_core::streaming::CompletionStream,
    pending: VecDeque<serde_json::Value>,
    parts: HashMap<usize, (Option<String>, String)>,
    cancel: CancelFlag,
    cancelled: bool,
}

impl Iterator for RigChatStream {
    type Item = Result<serde_json::Value, FactoryError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.cancelled {
                return None;
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.cancelled = true;
                return Some(Err(FactoryError::new("chat stream cancelled".to_owned())));
            }
            if let Some(chunk) = self.pending.pop_front() {
                return Some(Ok(chunk));
            }
            let next = self.runtime.block_on(async {
                tokio::select! {
                    next = futures::StreamExt::next(&mut self.streamed) => Some(next),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => None,
                }
            });
            match next {
                None => continue,
                Some(None) => return None,
                Some(Some(Err(error))) => {
                    return Some(Err(FactoryError::new(error.to_string())));
                }
                Some(Some(Ok(Item::Event(event)))) => {
                    absorb(&mut self.parts, &mut self.pending, event)
                }
                Some(Some(Ok(Item::Unknown(_)))) => {}
            }
        }
    }
}

fn absorb(
    parts: &mut HashMap<usize, (Option<String>, String)>,
    pending: &mut VecDeque<serde_json::Value>,
    event: StreamEvent,
) {
    match event {
        StreamEvent::Start {
            part,
            kind: PartKind::ToolCall,
            name,
            ..
        } => {
            parts.insert(
                part.index(),
                (name.map(|name| name.as_str().to_owned()), String::new()),
            );
        }
        StreamEvent::Arguments { part, json } => {
            if let Some((_, arguments)) = parts.get_mut(&part.index()) {
                arguments.push_str(&json);
            }
        }
        StreamEvent::End {
            part,
            content: AssistantContent::ToolCall(call),
        } => {
            let (name, arguments) = parts.remove(&part.index()).unwrap_or((None, String::new()));
            let name = name.unwrap_or_else(|| call.function.name.as_str().to_owned());
            let arguments = if arguments.is_empty() {
                call.function.raw_arguments()
            } else {
                arguments
            };
            pending.push_back(chunk(json!({
                "tool_calls": [{
                    "index": part.index(),
                    "id": call.id.wire(),
                    "type": "function",
                    "function": {"name": name, "arguments": arguments}
                }]
            })));
        }
        StreamEvent::Text { text, .. } => {
            pending.push_back(chunk(json!({"content": text})));
        }
        _ => {}
    }
}

fn chunk(delta: serde_json::Value) -> serde_json::Value {
    json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": null}]
    })
}

fn rig_request(body: &serde_json::Value) -> Result<CompletionRequest, FactoryError> {
    let model = body
        .get("model")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| FactoryError::new("chat request has no model".to_owned()))?;
    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| FactoryError::new("chat request has no messages".to_owned()))?;
    let tools = body.get("tools").and_then(serde_json::Value::as_array);
    let mut request = CompletionRequest::new(Message::user(""));
    request.model = Some(model.to_owned());
    request.chat_history = rig_messages(messages)?;
    request.tools = rig_tools(tools)?;
    request.tool_choice = Some(ToolChoice::Auto);
    Ok(request)
}

fn rig_messages(
    messages: &[serde_json::Value],
) -> Result<Vec<std::sync::Arc<Message>>, FactoryError> {
    let mut history = Vec::with_capacity(messages.len());
    let mut call_names: HashMap<String, ToolName> = HashMap::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("chat message has no role".to_owned()))?;
        let converted = match role {
            "system" => Message::system(content_text(message)?),
            "user" => Message::user(content_text(message)?),
            "assistant" => {
                let mut parts = Vec::new();
                if let Some(text) = message.get("content").and_then(serde_json::Value::as_str)
                    && !text.is_empty()
                {
                    parts.push(AssistantContent::text(text));
                }
                if let Some(calls) = message
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_array)
                {
                    for call in calls {
                        let id = call
                            .get("id")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| FactoryError::new("tool call has no id".to_owned()))?;
                        let function = call.get("function").ok_or_else(|| {
                            FactoryError::new("tool call has no function".to_owned())
                        })?;
                        let name = function
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| FactoryError::new("tool call has no name".to_owned()))?;
                        let name = ToolName::new(name).map_err(|_| {
                            FactoryError::new("tool call has an empty name".to_owned())
                        })?;
                        let arguments = function
                            .get("arguments")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("{}");
                        let arguments = serde_json::from_str(arguments)
                            .unwrap_or_else(|_| serde_json::Value::String(arguments.to_owned()));
                        parts.push(AssistantContent::ToolCall(ToolCall {
                            id: CallId::from_wire(id),
                            function: ToolFunction::new(name.clone(), arguments),
                            native: None,
                        }));
                        call_names.insert(id.to_owned(), name);
                    }
                }
                Message::Assistant(AssistantMessage::new(parts))
            }
            "tool" => {
                let id = message
                    .get("tool_call_id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        FactoryError::new("tool message has no tool_call_id".to_owned())
                    })?;
                let name = call_names.get(id).cloned().ok_or_else(|| {
                    FactoryError::new(format!("tool message names unknown call {id}"))
                })?;
                let content = message
                    .get("content")
                    .map(content_value)
                    .unwrap_or_default();
                Message::tool_result(CallId::from_wire(id), name, content)
            }
            other => {
                return Err(FactoryError::new(format!("unsupported chat role: {other}")));
            }
        };
        history.push(std::sync::Arc::new(converted));
    }
    Ok(history)
}

fn content_text(message: &serde_json::Value) -> Result<String, FactoryError> {
    message
        .get("content")
        .map(content_value)
        .ok_or_else(|| FactoryError::new("chat message has no content".to_owned()))
}

fn content_value(content: &serde_json::Value) -> String {
    content
        .as_str()
        .map_or_else(|| content.to_string(), str::to_owned)
}

fn rig_tools(
    tools: Option<&Vec<serde_json::Value>>,
) -> Result<Vec<std::sync::Arc<ToolDefinition>>, FactoryError> {
    let Some(tools) = tools else {
        return Ok(Vec::new());
    };
    let mut definitions = Vec::with_capacity(tools.len());
    for tool in tools {
        let function = tool
            .get("function")
            .ok_or_else(|| FactoryError::new("tool has no function".to_owned()))?;
        let name = function
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("tool has no name".to_owned()))?;
        let name = ToolName::new(name)
            .map_err(|_| FactoryError::new("tool has an empty name".to_owned()))?;
        let description = function
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let parameters = function
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        definitions.push(std::sync::Arc::new(ToolDefinition::new(
            name,
            description,
            parameters,
        )));
    }
    Ok(definitions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_fixture(root: &std::path::Path) -> std::io::Result<PathBuf> {
        let worktree = root.join("worktree");
        std::fs::create_dir_all(worktree.join("src"))?;
        std::fs::write(
            worktree.join("Cargo.toml"),
            "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )?;
        std::fs::write(
            worktree.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"tiny\"\nversion = \"0.1.0\"\n",
        )?;
        std::fs::write(
            worktree.join("src/lib.rs"),
            "#[test]\nfn ok() {\n    assert_eq!(1 + 1, 2);\n}\n",
        )?;
        Ok(worktree)
    }

    fn private_temp() -> std::io::Result<PathBuf> {
        let base = std::env::temp_dir().join(format!("rig-smoke-{}", std::process::id()));
        std::fs::create_dir_all(&base)?;
        let mut perms = std::fs::metadata(&base)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
        std::fs::set_permissions(&base, perms)?;
        Ok(base)
    }

    #[tokio::test]
    #[ignore]
    async fn smoke_rig_tool_call() {
        let temp = match private_temp() {
            Ok(path) => path,
            Err(error) => panic!("private temp failed: {error}"),
        };
        let fixture = match write_fixture(&temp) {
            Ok(path) => path,
            Err(error) => panic!("fixture failed: {error}"),
        };
        let (worktree, package) = match std::env::var("SCARLETT_RIG_WORKTREE") {
            Ok(value) if !value.is_empty() => (
                PathBuf::from(value),
                env_or("SCARLETT_RIG_PACKAGE", "factory-sandbox"),
            ),
            _ => (fixture, "tiny".to_owned()),
        };
        let filter = match std::env::var("SCARLETT_RIG_FILTER") {
            Ok(value) if !value.is_empty() => Some(value),
            _ => None,
        };
        let receipt = match smoke(worktree, temp.clone(), package, filter).await {
            Ok(receipt) => receipt,
            Err(error) => panic!("rig smoke failed: {error}"),
        };
        let encoded = match serde_json::to_string_pretty(&receipt) {
            Ok(text) => text,
            Err(error) => panic!("receipt encoding failed: {error}"),
        };
        println!("{encoded}");
        if let Ok(path) = std::env::var("SCARLETT_RIG_RECEIPT")
            && !path.is_empty()
        {
            match std::fs::write(&path, format!("{encoded}\n")) {
                Ok(()) => {}
                Err(error) => panic!("receipt write failed for {path}: {error}"),
            }
        }
        assert_eq!(receipt.outcome["status"], json!("succeeded"), "{encoded}");
        let stdout = receipt.outcome["stdout"].as_str().unwrap_or("");
        assert!(stdout.contains("test result"), "{encoded}");
        if let Err(error) = std::fs::remove_dir_all(&temp) {
            panic!("temp cleanup failed: {error}");
        }
    }

    #[test]
    fn rig_request_maps_engine_messages_and_tools() {
        let body = json!({
            "model": "loopback-replay",
            "messages": [
                {"role": "system", "content": "You are Scarlett."},
                {"role": "user", "content": "Run the tool."},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function",
                     "function": {"name": "run_cargo_test", "arguments": "{\"package\":\"tiny\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "{\"status\":\"succeeded\"}"}
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "run_cargo_test",
                    "description": "run tests",
                    "parameters": {"type": "object", "properties": {"package": {"type": "string"}}}
                }
            }],
            "tool_choice": "auto",
            "stream": true
        });
        let request = match rig_request(&body) {
            Ok(request) => request,
            Err(error) => panic!("request mapping failed: {error}"),
        };
        assert_eq!(request.chat_history.len(), 4);
        assert!(
            matches!(request.chat_history[0].as_ref(), Message::System { content } if content == "You are Scarlett.")
        );
        assert!(matches!(
            request.chat_history[1].as_ref(),
            Message::User { .. }
        ));
        let Message::Assistant(assistant) = request.chat_history[2].as_ref() else {
            panic!("assistant message missing");
        };
        let calls = assistant.tool_calls().collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name.as_str(), "run_cargo_test");
        assert_eq!(calls[0].function.raw_arguments(), "{\"package\":\"tiny\"}");
        let Message::User { content } = request.chat_history[3].as_ref() else {
            panic!("tool result message missing");
        };
        assert!(matches!(
            content[0],
            rig_core::completion::message::UserContent::ToolResult(_)
        ));
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.tools[0].name.as_str(), "run_cargo_test");
        assert_eq!(request.tools[0].description, "run tests");
        assert_eq!(request.model.as_deref(), Some("loopback-replay"));
    }

    #[test]
    fn rig_stream_events_become_chat_chunks() {
        let mut parts = HashMap::new();
        let mut pending = VecDeque::new();
        let part = rig_core::streaming::Part::new(0);
        let name = ToolName::new("run_cargo_test").unwrap_or_else(|_| unreachable!());
        absorb(
            &mut parts,
            &mut pending,
            StreamEvent::Start {
                part,
                kind: PartKind::ToolCall,
                name: Some(name.clone()),
            },
        );
        absorb(
            &mut parts,
            &mut pending,
            StreamEvent::Arguments {
                part,
                json: "{\"package\":".to_owned(),
            },
        );
        absorb(
            &mut parts,
            &mut pending,
            StreamEvent::Arguments {
                part,
                json: "\"tiny\"}".to_owned(),
            },
        );
        let call = ToolCall {
            id: CallId::from_wire("call_9"),
            function: ToolFunction::new(name, json!({"package": "tiny"})),
            native: None,
        };
        absorb(
            &mut parts,
            &mut pending,
            StreamEvent::End {
                part,
                content: AssistantContent::ToolCall(call),
            },
        );
        let chunk = pending
            .pop_front()
            .unwrap_or_else(|| panic!("no tool chunk"));
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["id"],
            json!("call_9")
        );
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            json!("run_cargo_test")
        );
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            json!("{\"package\":\"tiny\"}")
        );
    }
}
