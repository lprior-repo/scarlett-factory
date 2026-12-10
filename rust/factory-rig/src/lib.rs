use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::ToolChoice;
use rig_core::prelude::{Message, ProviderError, Tool};
use rig_core::providers::openai::OpenAIConfig;
use rig_core::tool::{ToolContext, decode_args, tool_definition};
use rig_core::wasm_compat::WasmCompatSend;
use serde_json::{Value, json};

use factory_sandbox::AllowedRoots;
use factory_turn::FactoryError;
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

    fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> impl Future<Output = Result<Self::Output, Self::Error>> + WasmCompatSend {
        async move {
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
        if let Ok(path) = std::env::var("SCARLETT_RIG_RECEIPT") {
            if !path.is_empty() {
                match std::fs::write(&path, format!("{encoded}\n")) {
                    Ok(()) => {}
                    Err(error) => panic!("receipt write failed for {path}: {error}"),
                }
            }
        }
        assert_eq!(receipt.outcome["status"], json!("succeeded"), "{encoded}");
        let stdout = receipt.outcome["stdout"].as_str().unwrap_or("");
        assert!(stdout.contains("test result"), "{encoded}");
        if let Err(error) = std::fs::remove_dir_all(&temp) {
            panic!("temp cleanup failed: {error}");
        }
    }
}
