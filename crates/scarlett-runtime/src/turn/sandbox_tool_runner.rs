use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::runtime::Builder;
use tokio::sync::watch;

use crate::sandbox::supervisor;
use crate::sandbox::{
    AllowedRoots, JobOutcome, JobRequest, JobSpec, JobStatus, SandboxError, Toolchain,
};
use crate::turn::FactoryError;
use crate::turn::controller_turn::ToolRunner;

pub const RUN_CARGO_CHECK: &str = "run_cargo_check";
pub const RUN_CARGO_TEST: &str = "run_cargo_test";

const JOB_TIMEOUT: Duration = Duration::from_secs(900);
const OUTPUT_LIMIT_BYTES: usize = 1_048_576;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CargoTestArgs {
    directory: Option<PathBuf>,
    package: String,
    filter: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CargoCheckArgs {
    directory: Option<PathBuf>,
    package: String,
}

struct Command {
    spec: JobSpec,
    cancel: watch::Receiver<bool>,
    reply: Sender<Result<JobOutcome, SandboxError>>,
}

struct Worker {
    commands: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn start() -> Result<Self, FactoryError> {
        let (commands, receiver) = mpsc::channel();
        let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("factory-sandbox-runner".to_owned())
            .spawn(move || run_worker(receiver, ready_sender))
            .map_err(|error| {
                FactoryError::new(format!("sandbox runner thread spawn failed: {error}"))
            })?;
        match ready_receiver.recv() {
            Ok(Ok(())) => Ok(Self {
                commands,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(FactoryError::new(format!(
                    "sandbox runner failed to start: {error}"
                )))
            }
            Err(_) => {
                let _ = thread.join();
                Err(FactoryError::new(
                    "sandbox runner exited before startup".to_owned(),
                ))
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let (closed, _) = mpsc::channel();
        let commands = std::mem::replace(&mut self.commands, closed);
        drop(commands);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("sandbox runner worker panicked during shutdown");
        }
    }
}

fn run_worker(receiver: Receiver<Command>, ready: SyncSender<Result<(), String>>) {
    let runtime = match Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(error.to_string()));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    while let Ok(command) = receiver.recv() {
        let outcome = runtime.block_on(supervisor::run(command.spec, command.cancel));
        let _ = command.reply.send(outcome);
    }
}

fn toolchain_from_env() -> Result<Toolchain, FactoryError> {
    let cargo = std::env::var("SCARLETT_CARGO")
        .map_err(|_| FactoryError::new("SCARLETT_CARGO is not set".to_owned()))?;
    let rustc = std::env::var("SCARLETT_RUSTC")
        .map_err(|_| FactoryError::new("SCARLETT_RUSTC is not set".to_owned()))?;
    Ok(Toolchain {
        cargo: PathBuf::from(cargo),
        rustc: PathBuf::from(rustc),
    })
}

fn status_name(status: &JobStatus) -> &'static str {
    match status {
        JobStatus::Succeeded => "succeeded",
        JobStatus::Failed { .. } => "failed",
        JobStatus::TimedOut => "timed_out",
        JobStatus::Cancelled => "cancelled",
        JobStatus::OutputLimit => "output_limit",
    }
}

fn outcome_json(outcome: &JobOutcome) -> Value {
    json!({
        "status": status_name(&outcome.status),
        "exit_code": outcome.exit_code,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
        "duration_millis": outcome.duration_millis,
        "process_group": outcome.process_group,
    })
}

#[derive(Clone, Copy)]
pub struct RunnerLimits {
    pub timeout: Duration,
    pub output_limit_bytes: usize,
    pub staging_limit_bytes: u64,
    pub cpu_seconds: Option<u64>,
}

impl Default for RunnerLimits {
    fn default() -> Self {
        Self {
            timeout: JOB_TIMEOUT,
            output_limit_bytes: OUTPUT_LIMIT_BYTES,
            staging_limit_bytes: crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: Some(300),
        }
    }
}

#[derive(Clone)]
pub struct CancelHandle {
    slot: Arc<Mutex<Option<watch::Sender<bool>>>>,
}

impl CancelHandle {
    pub fn cancel(&self) -> Result<(), FactoryError> {
        match self.slot.lock() {
            Ok(guard) => {
                if let Some(sender) = guard.as_ref() {
                    let _ = sender.send(true);
                }
                Ok(())
            }
            Err(_) => Err(FactoryError::new("sandbox cancel slot poisoned".to_owned())),
        }
    }
}

pub struct SandboxToolRunner {
    roots: AllowedRoots,
    toolchain: Toolchain,
    limits: RunnerLimits,
    cancel: Arc<Mutex<Option<watch::Sender<bool>>>>,
    worker: Option<Worker>,
}

impl SandboxToolRunner {
    pub fn new(roots: AllowedRoots) -> Result<Self, FactoryError> {
        Self::with_limits(roots, RunnerLimits::default())
    }

    pub fn with_limits(roots: AllowedRoots, limits: RunnerLimits) -> Result<Self, FactoryError> {
        let toolchain = toolchain_from_env()?;
        Ok(Self {
            roots,
            toolchain,
            limits,
            cancel: Arc::new(Mutex::new(None)),
            worker: None,
        })
    }

    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle {
            slot: Arc::clone(&self.cancel),
        }
    }
}

impl ToolRunner for SandboxToolRunner {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        let (request, directory) = match name {
            RUN_CARGO_TEST => {
                let CargoTestArgs {
                    package,
                    filter,
                    directory,
                } = serde_json::from_value(args.clone())
                    .map_err(|error| FactoryError::new(error.to_string()))?;
                (JobRequest::CargoTest { package, filter }, directory)
            }
            RUN_CARGO_CHECK => {
                let CargoCheckArgs { package, directory } = serde_json::from_value(args.clone())
                    .map_err(|error| FactoryError::new(error.to_string()))?;
                (JobRequest::CargoCheck { package }, directory)
            }
            _ => return Err(FactoryError::new(format!("unsupported tool: {name}"))),
        };
        let spec = JobSpec {
            roots: self.roots.clone(),
            toolchain: self.toolchain.clone(),
            request,
            directory,
            timeout: self.limits.timeout,
            output_limit_bytes: self.limits.output_limit_bytes,
            staging_limit_bytes: self.limits.staging_limit_bytes,
            cpu_seconds: self.limits.cpu_seconds,
        };
        let (cancel_sender, cancel_receiver) = watch::channel(false);
        match self.cancel.lock() {
            Ok(mut guard) => *guard = Some(cancel_sender),
            Err(_) => return Err(FactoryError::new("sandbox cancel slot poisoned".to_owned())),
        }
        let outcome = (|| {
            let worker = match &mut self.worker {
                Some(worker) => worker,
                None => self.worker.insert(Worker::start()?),
            };
            let (reply, receiver) = mpsc::channel();
            let stopped = || FactoryError::new("sandbox runner worker stopped".to_owned());
            let dispatched = worker.commands.send(Command {
                spec,
                cancel: cancel_receiver,
                reply,
            });
            match dispatched {
                Ok(()) => receiver.recv().map_err(|_| stopped()),
                Err(_) => Err(stopped()),
            }
        })();
        let outcome = match outcome {
            Err(error) => {
                // The worker thread died (a panic inside the supervisor is the
                // reachable case): drop it so the next call spawns a fresh
                // worker instead of failing every later call forever.
                self.worker = None;
                Err(error)
            }
            Ok(outcome) => Ok(outcome),
        };
        if let Ok(mut guard) = self.cancel.lock() {
            *guard = None;
        }
        let outcome =
            outcome?.map_err(|error: SandboxError| FactoryError::new(error.to_string()))?;
        Ok(outcome_json(&outcome))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKER_STOPPED: &str = "sandbox runner worker stopped";

    /// A worker whose thread takes one command and dies without replying,
    /// like a panic inside the supervisor.
    fn dying_worker() -> Worker {
        let (commands, receiver) = mpsc::channel::<Command>();
        let thread = thread::spawn(move || {
            let _command = receiver.recv();
        });
        Worker {
            commands,
            thread: Some(thread),
        }
    }

    #[test]
    fn dead_worker_is_replaced_so_the_next_run_reaches_a_live_worker() {
        // Nested roots make the supervisor reject the job in `Scope::new`
        // before any toolchain, cache or sandbox state is consulted, so the
        // test needs no environment variables and no external tools.
        let worktree = tempfile::tempdir().expect("worktree");
        let temp = worktree.path().join("scratch");
        std::fs::create_dir(&temp).expect("temp root");
        let mut runner = SandboxToolRunner {
            roots: AllowedRoots {
                worktree: worktree.path().to_path_buf(),
                temp,
            },
            toolchain: Toolchain {
                cargo: PathBuf::from("/unused/bin/cargo"),
                rustc: PathBuf::from("/unused/bin/rustc"),
            },
            limits: RunnerLimits::default(),
            cancel: Arc::new(Mutex::new(None)),
            worker: Some(dying_worker()),
        };
        let args = json!({"package": "slow"});

        let error = runner
            .run(RUN_CARGO_CHECK, &args)
            .expect_err("a worker that died mid-job cannot answer");
        assert!(error.to_string().contains(WORKER_STOPPED), "{error}");
        assert!(
            runner.worker.is_none(),
            "the dead worker must be dropped so the next run respawns"
        );
        assert!(
            runner.cancel.lock().expect("cancel slot").is_none(),
            "the cancel slot must be cleared after a failed run"
        );

        // A fresh worker answers with the supervisor's own verdict, proving
        // the job was dispatched and a reply came back.
        let error = runner
            .run(RUN_CARGO_CHECK, &args)
            .expect_err("nested roots are rejected by the supervisor");
        let message = error.to_string();
        assert!(
            message.contains("path escapes the allowed roots"),
            "{message}"
        );
        assert!(!message.contains(WORKER_STOPPED), "{message}");
        assert!(
            runner.worker.is_some(),
            "a live worker must be kept for later runs"
        );
    }
}
