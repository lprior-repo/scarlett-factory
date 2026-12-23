use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use scarlett_runtime::providers::RigChatProvider;
use scarlett_runtime::run_start::checkout::patch_format;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::controller_chat::TurnFuture;
use scarlett_runtime::turn::controller_turn::{
    ApprovalDecision, AsyncApprovalGate, AsyncEventSink, AsyncRowSink, AsyncToolRunner,
    AsyncTurnDeps, Clock, IdSource, RequestBudget, TurnConfig, send_async_streaming,
};
use scarlett_runtime::turn::thread_history::ThreadHistory;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

const READ: &str = "factory_read_file";
const APPLY: &str = "factory_apply_patch";
const MAX_STEPS: usize = 12;

struct Ids;
impl IdSource for Ids {
    fn next_id(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

struct WallClock;
impl Clock for WallClock {
    fn now(&self) -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }
}

struct Approve;
impl AsyncApprovalGate for Approve {
    fn arm<'a>(
        &'a mut self,
        _: &'a str,
        _: &'a str,
        _: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }
    fn decide<'a>(
        &'a mut self,
        _: &'a str,
        _: &'a str,
        _: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async { Ok(ApprovalDecision::Approved) })
    }
}

struct Rows;
impl AsyncRowSink for Rows {
    fn save<'a>(&'a mut self, _: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }
    fn reserve_request<'a>(
        &'a mut self,
        _: &'a str,
        current: RequestBudget,
        tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        Box::pin(async move { Ok(current.after_request(tokens)) })
    }
}

struct Events;
impl AsyncEventSink for Events {
    fn emit<'a>(&'a mut self, _: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }
}

struct NoHistory;
impl ThreadHistory for NoHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(Vec::new())
    }
}

struct Checkout {
    root: PathBuf,
    applied: bool,
    calls: Vec<String>,
}

impl Checkout {
    async fn execute(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        let argument = |key: &str| {
            args[key]
                .as_str()
                .filter(|_| args.as_object().is_some_and(|object| object.len() == 1))
                .ok_or_else(|| FactoryError::new(format!("Expected only {key}")))
        };
        match name {
            READ => {
                let path = argument("path")?;
                let invalid =
                    || FactoryError::new("Expected a regular repository file up to 64 KiB");
                if Path::new(path)
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
                {
                    return Err(invalid());
                }
                let content = tokio::fs::read_to_string(self.root.join(path))
                    .await
                    .map_err(|_| invalid())?;
                if content.len() > 65_536 {
                    return Err(invalid());
                }
                Ok(json!({"path":path,"content":content}))
            }
            APPLY => {
                let patch = argument("patch")?;
                if self.applied {
                    return Err(FactoryError::new(
                        "An existing tree may be repaired only after a completed failed unfiltered test run",
                    ));
                }
                let patch = patch_format::unified(patch, |path| {
                    std::fs::read_to_string(self.root.join(path))
                        .map_err(|error| format!("{path}: {error}"))
                })
                .map_err(FactoryError::new)?;
                let patch = format!("{}\n", patch.strip_suffix('\n').unwrap_or(&patch));
                git(
                    &self.root,
                    &["apply", "--index", "--whitespace=error", "-"],
                    patch.as_bytes(),
                )
                .await?;
                self.applied = true;
                let tree = git(&self.root, &["write-tree"], b"").await?;
                Ok(json!({"status":"applied","tree":tree.trim()}))
            }
            _ => Err(FactoryError::new(format!("unsupported tool: {name}"))),
        }
    }
}

impl AsyncToolRunner for Checkout {
    fn run<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move {
            let result = self.execute(name, args).await;
            self.calls.push(match &result {
                Ok(_) => name.to_owned(),
                Err(error) => format!("{name}: {error}"),
            });
            Ok(result.unwrap_or_else(|error| json!({"isError":true,"content":error.to_string()})))
        })
    }
}

async fn git(root: &Path, args: &[&str], input: &[u8]) -> Result<String, FactoryError> {
    let failed = |error: std::io::Error| FactoryError::new(error.to_string());
    let mut child = tokio::process::Command::new("/usr/bin/git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input).await.map_err(failed)?;
    }
    let output = child.wait_with_output().await.map_err(failed)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(FactoryError::new(format!(
            "Git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn tools() -> Vec<Value> {
    [
        (READ, "Read a UTF-8 file up to 64 KiB from the checked out repository.", "path"),
        (APPLY, "Add, edit or delete ordinary files. Send either *** Begin Patch with *** Add File, *** Update File and *** Delete File sections, closed by *** End Patch, or a unified diff. A refused patch changes nothing and returns the reason.", "patch"),
    ]
    .into_iter()
    .map(|(name, description, key)| {
        json!({"type":"function","function":{"name":name,"description":description,
            "parameters":{"type":"object","properties":{key:{"type":"string"}},"required":[key],"additionalProperties":false}}})
    })
    .collect()
}

async fn worker(
    root: PathBuf,
    model: String,
    instructions: String,
    provider: Arc<RigChatProvider>,
) -> Value {
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let config = TurnConfig {
        model,
        provider: "bench".to_owned(),
        instructions,
        logical_turn_id: name.clone(),
        thread_id: name.clone(),
        resource_id: "bench".to_owned(),
        tools: tools(),
        max_steps: MAX_STEPS,
        yolo: true,
    };
    let text = format!(
        "Work item {name}. Read TASK.md at the repository root, add solution.py at the repository root as it describes, then finish."
    );
    let mut checkout = Checkout {
        root,
        applied: false,
        calls: Vec::new(),
    };
    let started = Instant::now();
    let result = send_async_streaming(
        &config,
        &text,
        AsyncTurnDeps {
            provider: &*provider,
            ids: &mut Ids,
            clock: &WallClock,
            tools: &mut checkout,
            approval: &mut Approve,
            cancel: Arc::new(AtomicBool::new(false)),
            history: &NoHistory,
            sink: &mut Rows,
        },
        &mut Events,
    )
    .await;
    let end = match result {
        Ok(completion) => format!("{:?}", completion.terminal),
        Err(error) => format!("failed: {error}"),
    };
    json!({"task":name,"end":end,"applied":checkout.applied,"ms":started.elapsed().as_millis() as u64,"calls":checkout.calls})
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [work, url, model, instructions] = args.as_slice() else {
        return Err("usage: worker_swarm WORK_DIR BASE_URL MODEL INSTRUCTIONS_FILE".into());
    };
    let instructions = std::fs::read_to_string(instructions)?;
    let provider = Arc::new(RigChatProvider::new(url, "bench").map_err(|error| error.to_string())?);
    let mut roots = std::fs::read_dir(work)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    roots.sort();
    let mut workers = tokio::task::JoinSet::new();
    for root in roots {
        workers.spawn(worker(
            root,
            model.clone(),
            instructions.clone(),
            Arc::clone(&provider),
        ));
    }
    while let Some(outcome) = workers.join_next().await {
        println!("{}", outcome?);
    }
    Ok(())
}
