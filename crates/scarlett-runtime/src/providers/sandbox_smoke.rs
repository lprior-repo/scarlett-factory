use std::path::PathBuf;
use std::sync::Arc;

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::ToolChoice;
use rig_core::prelude::{Message, ProviderError, Tool};
use rig_core::providers::openai::OpenAIConfig;
use rig_core::tool::{ToolContext, decode_args, tool_definition};
use serde_json::{Value, json};

use crate::sandbox::AllowedRoots;
use crate::turn::FactoryError;
use crate::turn::controller_turn::AsyncToolRunner;
use crate::turn::sandbox_tool_runner::{RUN_CARGO_TEST, SandboxToolRunner};

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunCargoTestArgs {
    pub package: String,
    pub filter: Option<String>,
}

pub struct RunCargoTestTool {
    runner: tokio::sync::Mutex<SandboxToolRunner>,
}

impl RunCargoTestTool {
    pub fn new(runner: SandboxToolRunner) -> Self {
        Self {
            runner: tokio::sync::Mutex::new(runner),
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
        let encoded =
            serde_json::to_value(&args).map_err(|error| FactoryError::new(error.to_string()))?;
        self.runner.lock().await.run(Self::NAME, &encoded).await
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

pub(super) fn env_or(key: &str, default: &str) -> String {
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
    let runner = SandboxToolRunner::new_with_cancel(
        roots,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )?;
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
