//! A stand-in for Petri's command step, for tests only: it runs real `bash`
//! on this machine. Scarlett's own command step runs no shell. This file is
//! Scarlett's, not Petri's.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use attractor_steps::blobs::{hydrate, offload_updates, offload_value};
use attractor_steps::{
    BranchStep, ExplicitRoutes, FanInStep, ForkStep, LocalBlobStore, OutputStore, Stage, directive,
};
use frontend_attractor::Policy;
use frontend_attractor::kinds::StageOutcome;
use ir::{Control, LogStream, Outcome, Value};
use runtime::Runtime;
use serde::Deserialize;
use serde_json::json;
use steps::{Step, StepCtx};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

#[derive(Deserialize)]
pub struct CommandConfig {
    node: String,
    script: String,
    #[serde(default)]
    stdin: Value,
    output_schema: Option<Value>,
    on_failure: Option<Policy>,
    on_retries_exhausted: Option<Policy>,
    routes: Option<ExplicitRoutes>,
    #[serde(default)]
    kv: Value,
}

pub struct CommandStep;

#[async_trait::async_trait]
impl Step for CommandStep {
    const NAME: &'static str = "attractor/command";
    type Config = CommandConfig;

    async fn run(&self, config: CommandConfig, mut ctx: StepCtx) -> Outcome {
        let store = ctx.capability::<OutputStore>();
        let stdin = match &store {
            Some(store) => hydrate(config.stdin, store.0.as_ref()).await,
            None => config.stdin,
        };
        let stdin = match stdin {
            Value::Null => String::new(),
            Value::String(text) => text,
            other => other.to_string(),
        };
        let mut child = Command::new("bash")
            .current_dir(&ctx.capability::<Workspace>().expect("the test sets it").0)
            .args(["-c", &format!("exec 2>&1\n{}", config.script)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("bash starts");
        let mut input = child.stdin.take().expect("piped");
        tokio::spawn(async move {
            let _ = input.write_all(stdin.as_bytes()).await;
        });
        let mut reader = child.stdout.take().expect("piped");
        let mut output = Vec::new();
        let mut stopping = false;
        loop {
            tokio::select! {
                read = reader.read_to_end(&mut output) => {
                    read.expect("readable");
                    break;
                }
                control = ctx.control.recv() => {
                    match control {
                        Some(Control::Kill) | None => return Outcome::cancelled(),
                        // The script may catch this and take its time.
                        Some(Control::Cancel) => {
                            stopping = true;
                            let id = child.id().expect("bash is running").to_string();
                            let _ = Command::new("kill").args(["-TERM", &id]).status().await;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        let status = child.wait().await.expect("bash ends");
        if stopping {
            return Outcome::cancelled();
        }
        let output = String::from_utf8_lossy(&output).into_owned();
        for line in output.lines() {
            ctx.log(LogStream::Stdout, line).await;
        }
        let mut stage = if status.success() {
            Stage::new(StageOutcome::Succeeded, config.on_failure)
        } else {
            let code = status.code().unwrap_or(-1);
            Stage::failed(
                format!("script exited with status {code}\n{}", output.trim_end()),
                &format!("exit_status:{code}"),
                config.on_failure,
            )
        };
        stage.output.insert("exit_status".into(), json!(status.code()));
        if status.success() && config.output_schema == Some(json!("routing")) {
            match directive::parse(&output) {
                Ok(directive) => directive.apply_to(&mut stage),
                Err(error) => {
                    stage = Stage::failed(error.to_string(), "bad_output", config.on_failure);
                }
            }
        }
        stage.context_updates.insert("command.output".into(), json!(output));
        let mut stdout = json!(output);
        if let Some(store) = &store {
            offload_value(&mut stdout, store.0.as_ref()).await;
            offload_updates(&mut stage.context_updates, store.0.as_ref()).await;
        }
        stage.output.insert("stdout".into(), stdout);
        stage
            .with_routing(config.routes, config.kv)
            .with_retries(config.on_retries_exhausted, ctx.is_final_attempt())
            .into_outcome(&config.node)
    }
}

/// Where Petri's host sandbox would put the first scope's files.
struct Workspace(PathBuf);

/// The start and the end, which only succeed.
#[allow(dead_code)]
pub struct StageStep;

#[async_trait::async_trait]
impl Step for StageStep {
    const NAME: &'static str = "attractor/stage";
    type Config = Value;

    async fn run(&self, config: Value, _: StepCtx) -> Outcome {
        let node = config["node"].as_str().unwrap_or_default();
        Stage::new(StageOutcome::Succeeded, None).into_outcome(node)
    }
}

pub const BLOBS_DIR: &str = "blobs";

/// Upstream's `services`, less the hooks and the retained sessions.
pub fn services(runtime: Runtime) -> Runtime {
    runtime.run_services(|run_dir, caps| {
        let work = run_dir.join("scopes/invocation-0-scope-0/work");
        std::fs::create_dir_all(&work).expect("the run folder is writable");
        let store = LocalBlobStore::new(run_dir.join(BLOBS_DIR));
        let caps = caps.provide(OutputStore(Arc::new(store)));
        (caps.provide(Workspace(work)), None)
    })
}

/// The real structural steps and the command step above.
#[allow(dead_code)]
pub fn standard() -> Runtime {
    Runtime::bare()
        .step(runtime::steps::NoopStep)
        .step(CommandStep)
        .step(ForkStep)
        .step(BranchStep)
        .step(FanInStep)
}
