use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use fabro_redact::redact_string;
use serde::Deserialize as _;
use serde_json::{Value, json};
use tokio::runtime::Builder;
use tokio::sync::{oneshot, watch};

use crate::turn::controller_chat::{CancelFlag, TurnFuture};

use crate::sandbox::supervisor;
use crate::sandbox::{
    AllowedRoots, JobOutcome, JobRequest, JobSpec, JobStatus, ResourceLimits, SandboxError,
    Toolchain,
};
use crate::turn::FactoryError;
use crate::turn::controller_turn::AsyncToolRunner;
use crate::turn::thread_history::truncate_head_tail;

pub const RUN_CARGO_CHECK: &str = "run_cargo_check";
pub const RUN_CARGO_TEST: &str = "run_cargo_test";

const JOB_TIMEOUT: Duration = Duration::from_secs(900);
const OUTPUT_LIMIT_BYTES: usize = 1_048_576;
const SANDBOX_STREAM_OUTPUT_LIMIT_BYTES: usize = 24 * 1024;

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
    cancel: CancelFlag,
    reply: oneshot::Sender<Result<JobOutcome, SandboxError>>,
}

#[derive(Default)]
struct WorkerState {
    stopping: bool,
    active_cancel: Option<oneshot::Sender<()>>,
}

struct Worker {
    commands: Sender<Command>,
    state: Arc<Mutex<WorkerState>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn start() -> Result<Self, FactoryError> {
        let (commands, receiver) = mpsc::channel();
        let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
        let state = Arc::new(Mutex::new(WorkerState::default()));
        let worker_state = Arc::clone(&state);
        let thread = thread::Builder::new()
            .name("factory-sandbox-runner".to_owned())
            .spawn(move || run_worker(receiver, ready_sender, worker_state))
            .map_err(|error| {
                FactoryError::new(format!("sandbox runner thread spawn failed: {error}"))
            })?;
        match ready_receiver.recv() {
            Ok(Ok(())) => Ok(Self {
                commands,
                state,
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
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopping = true;
        if let Some(cancel) = state.active_cancel.take() {
            let _ = cancel.send(());
        }
        drop(state);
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

fn run_worker(
    receiver: Receiver<Command>,
    ready: SyncSender<Result<(), String>>,
    state: Arc<Mutex<WorkerState>>,
) {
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
        let (cancel_sender, cancel_receiver) = oneshot::channel();
        let should_run = {
            let mut state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.stopping {
                false
            } else {
                state.active_cancel = Some(cancel_sender);
                true
            }
        };
        if !should_run {
            continue;
        }
        let outcome = runtime.block_on(run_command(command, cancel_receiver));
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active_cancel = None;
        if let Some((reply, result)) = outcome {
            let _ = reply.send(result);
        }
    }
}

async fn run_command(
    command: Command,
    worker_cancel: oneshot::Receiver<()>,
) -> Option<(
    oneshot::Sender<Result<JobOutcome, SandboxError>>,
    Result<JobOutcome, SandboxError>,
)> {
    let Command {
        spec,
        cancel,
        reply,
    } = command;
    if reply.is_closed() {
        return None;
    }
    let (cancel_sender, cancel_receiver) = watch::channel(false);
    let supervisor = supervisor::run(spec, cancel_receiver);
    tokio::pin!(supervisor);
    tokio::pin!(worker_cancel);
    let mut poll = tokio::time::interval(Duration::from_millis(10));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            result = &mut supervisor => return Some((reply, result)),
            _ = poll.tick() => {
                if cancel.load(Ordering::Relaxed) || reply.is_closed() {
                    let _ = cancel_sender.send(true);
                    return Some((reply, supervisor.await));
                }
            }
            _ = &mut worker_cancel => {
                let _ = cancel_sender.send(true);
                return Some((reply, supervisor.await));
            }
        }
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
        JobStatus::ResourceLimit => "resource_limit",
    }
}

fn is_test_evidence_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("test result: ")
        || (trimmed.starts_with("test ") && trimmed.ends_with(" ... ignored"))
        || trimmed.contains(" ... ignored,")
}

/// Bound cargo stdout with head+tail truncation while preserving any omitted
/// `test result:` / `... ignored` summary lines needed for test verification.
fn truncate_cargo_stdout(stdout: &str, max_bytes: usize) -> String {
    if stdout.len() <= max_bytes {
        return stdout.to_owned();
    }
    let worst_marker = format!("\n... [truncated {} bytes] ...\n", stdout.len());
    if max_bytes <= worst_marker.len() {
        return truncate_head_tail(stdout, max_bytes);
    }
    let content_budget = max_bytes - worst_marker.len();
    let head_budget = content_budget / 3;
    let tail_budget = content_budget - head_budget;
    let head_end = stdout.floor_char_boundary(head_budget);
    let tail_start = stdout.ceil_char_boundary(stdout.len().saturating_sub(tail_budget));
    if head_end >= tail_start {
        return stdout.to_owned();
    }
    let omitted_slice = &stdout[head_end..tail_start];
    let preserved: Vec<&str> = omitted_slice
        .lines()
        .filter(|line| is_test_evidence_line(line))
        .collect();
    if preserved.is_empty() {
        return truncate_head_tail(stdout, max_bytes);
    }
    let summary_block = format!("{}\n", preserved.join("\n"));
    let available = max_bytes
        .saturating_sub(worst_marker.len())
        .saturating_sub(summary_block.len());
    if available < 256 {
        return truncate_head_tail(stdout, max_bytes);
    }
    let head_end = stdout.floor_char_boundary(available / 3);
    let tail_start =
        stdout.ceil_char_boundary(stdout.len().saturating_sub(available - available / 3));
    if head_end >= tail_start {
        return stdout.to_owned();
    }
    let omitted = tail_start - head_end;
    let marker = format!("\n... [truncated {omitted} bytes] ...\n");
    let mut out = String::with_capacity(
        head_end + marker.len() + summary_block.len() + (stdout.len() - tail_start),
    );
    out.push_str(&stdout[..head_end]);
    out.push_str(&marker);
    out.push_str(&summary_block);
    out.push_str(&stdout[tail_start..]);
    out
}

fn outcome_json(outcome: &JobOutcome) -> Value {
    // Redact first: truncating could cut a secret into a piece no pattern matches.
    let [stdout, stderr] = [&outcome.stdout, &outcome.stderr].map(|text| redact_string(text));
    let stdout = truncate_cargo_stdout(&stdout, SANDBOX_STREAM_OUTPUT_LIMIT_BYTES);
    let stderr = truncate_head_tail(&stderr, SANDBOX_STREAM_OUTPUT_LIMIT_BYTES);
    json!({
        "status": status_name(&outcome.status),
        "exit_code": outcome.exit_code,
        "stdout": stdout,
        "stderr": stderr,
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

pub struct SandboxToolRunner {
    roots: AllowedRoots,
    toolchain: Toolchain,
    limits: RunnerLimits,
    resources: ResourceLimits,
    cancel: CancelFlag,
    worker: Option<Worker>,
}

impl SandboxToolRunner {
    pub fn new_with_cancel(roots: AllowedRoots, cancel: CancelFlag) -> Result<Self, FactoryError> {
        Self::with_cancel(roots, RunnerLimits::default(), cancel)
    }

    pub fn for_repository(
        roots: AllowedRoots,
        toolchain: Option<Toolchain>,
        cancel: CancelFlag,
    ) -> Result<Self, FactoryError> {
        let toolchain = toolchain.map_or_else(toolchain_from_env, Ok)?;
        Self::with_toolchain(roots, toolchain, RunnerLimits::default(), cancel)
    }

    pub fn with_cancel(
        roots: AllowedRoots,
        limits: RunnerLimits,
        cancel: CancelFlag,
    ) -> Result<Self, FactoryError> {
        Self::with_toolchain(roots, toolchain_from_env()?, limits, cancel)
    }

    fn with_toolchain(
        roots: AllowedRoots,
        toolchain: Toolchain,
        limits: RunnerLimits,
        cancel: CancelFlag,
    ) -> Result<Self, FactoryError> {
        let resources = ResourceLimits::from_environment()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            roots,
            toolchain,
            limits,
            resources,
            cancel,
            worker: None,
        })
    }
}

impl AsyncToolRunner for SandboxToolRunner {
    fn run<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move {
            let (request, directory) = match name {
                RUN_CARGO_TEST => {
                    let CargoTestArgs {
                        package,
                        filter,
                        directory,
                    } = match CargoTestArgs::deserialize(args) {
                        Ok(args) => args,
                        Err(error) => return Ok(refused(name, &error)),
                    };
                    (JobRequest::CargoTest { package, filter }, directory)
                }
                RUN_CARGO_CHECK => {
                    let CargoCheckArgs { package, directory } =
                        match CargoCheckArgs::deserialize(args) {
                            Ok(args) => args,
                            Err(error) => return Ok(refused(name, &error)),
                        };
                    (JobRequest::CargoCheck { package }, directory)
                }
                _ => return Ok(refused(name, &"unsupported tool")),
            };
            let names_directory = directory.is_some();
            let spec = JobSpec {
                roots: self.roots.clone(),
                toolchain: self.toolchain.clone(),
                request,
                directory,
                timeout: self.limits.timeout,
                output_limit_bytes: self.limits.output_limit_bytes,
                staging_limit_bytes: self.limits.staging_limit_bytes,
                cpu_seconds: self.limits.cpu_seconds,
                resources: self.resources,
            };
            if self.cancel.load(Ordering::Relaxed) {
                return Err(FactoryError::new("controller turn cancelled"));
            }
            let worker = match &mut self.worker {
                Some(worker) => worker,
                None => self.worker.insert(Worker::start()?),
            };
            let (reply, receiver) = oneshot::channel();
            let stopped = || FactoryError::new("sandbox runner worker stopped".to_owned());
            if worker
                .commands
                .send(Command {
                    spec,
                    cancel: Arc::clone(&self.cancel),
                    reply,
                })
                .is_err()
            {
                self.worker = None;
                return Err(stopped());
            }
            let outcome = match receiver.await {
                Ok(outcome) => outcome,
                Err(_) => {
                    self.worker = None;
                    return Err(stopped());
                }
            };
            job_result(name, names_directory, outcome)
        })
    }
}

/// An error result the model can read and correct in its next step.
fn refused(tool: &str, reason: &dyn std::fmt::Display) -> Value {
    json!({"isError":true,"content":format!("{tool}: {reason}")})
}

/// Arguments the sandbox rejected go back to the model. Every other sandbox
/// failure is ours, so it still ends the turn.
fn job_result(
    tool: &str,
    names_directory: bool,
    outcome: Result<JobOutcome, SandboxError>,
) -> Result<Value, FactoryError> {
    match outcome {
        Ok(outcome) => Ok(outcome_json(&outcome)),
        Err(
            error @ (SandboxError::InvalidName { .. } | SandboxError::NotCargoDirectory { .. }),
        ) => Ok(refused(tool, &error)),
        Err(error @ (SandboxError::NotAbsolute { .. } | SandboxError::PathEscape { .. }))
            if names_directory =>
        {
            Ok(refused(tool, &error))
        }
        Err(error) => Err(FactoryError::new(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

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
            state: Arc::new(Mutex::new(WorkerState::default())),
            thread: Some(thread),
        }
    }

    #[tokio::test]
    async fn wrong_arguments_are_answered_instead_of_ending_the_turn()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = tempfile::tempdir()?;
        let [worktree, temp] = ["worktree", "temp"].map(|name| scratch.path().join(name));
        std::fs::create_dir(&worktree)?;
        std::fs::create_dir(&temp)?;
        let tool = PathBuf::from("/usr/bin/true");
        let mut runner = SandboxToolRunner::for_repository(
            AllowedRoots { worktree, temp },
            Some(Toolchain {
                cargo: tool.clone(),
                rustc: tool,
            }),
            Arc::new(AtomicBool::new(false)),
        )?;
        for (tool, args, reason) in [
            (RUN_CARGO_TEST, json!({}), "package"),
            (
                RUN_CARGO_CHECK,
                json!({"package":"a","filter":"b"}),
                "filter",
            ),
            (
                RUN_CARGO_TEST,
                json!({"package":"a","directory":"crates/a"}),
                "omit directory",
            ),
            (
                RUN_CARGO_TEST,
                json!({"package":"a","directory":"../out"}),
                "escapes",
            ),
        ] {
            let answer = runner.run(tool, &args).await?;
            assert_eq!(answer["isError"], true, "{answer}");
            assert!(
                answer["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(reason)),
                "{answer}"
            );
        }
        Ok(())
    }

    #[test]
    fn dropping_worker_cancels_a_blocked_command_before_joining() {
        let (commands, _receiver) = mpsc::channel();
        let (cancel_sender, cancel_receiver) = oneshot::channel();
        let state = Arc::new(Mutex::new(WorkerState {
            stopping: false,
            active_cancel: Some(cancel_sender),
        }));
        let worker_state = Arc::clone(&state);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let (entered, entered_receiver) = mpsc::sync_channel(1);
        let thread = thread::spawn(move || {
            let runtime = Builder::new_current_thread().enable_all().build();
            let Ok(runtime) = runtime else {
                return;
            };
            let was_cancelled = runtime.block_on(async {
                let _ = entered.send(());
                tokio::select! {
                    result = cancel_receiver => result.is_ok(),
                    _ = tokio::time::sleep(Duration::from_secs(5)) => false,
                }
            });
            worker_cancelled.store(was_cancelled, Ordering::SeqCst);
        });
        let worker = Worker {
            commands,
            state: worker_state,
            thread: Some(thread),
        };
        entered_receiver.recv().expect("blocked worker entered");

        drop(worker);

        assert!(
            cancelled.load(Ordering::SeqCst),
            "worker shutdown must cancel active work before joining it"
        );
    }

    #[tokio::test]
    async fn dead_worker_is_replaced_so_the_next_run_reaches_a_live_worker() {
        // Nested roots make the supervisor reject the job in `Scope::new`
        // before any toolchain, cache or sandbox state is consulted, so the
        // test needs no environment variables and no external tools.
        let worktree = tempfile::tempdir().expect("worktree");
        let temp = worktree.path().join("scratch");
        std::fs::create_dir(&temp).expect("temp root");
        let cancel = Arc::new(AtomicBool::new(false));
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
            resources: ResourceLimits::default(),
            cancel,
            worker: Some(dying_worker()),
        };
        let args = json!({"package": "slow"});

        let error = runner
            .run(RUN_CARGO_CHECK, &args)
            .await
            .expect_err("a worker that died mid-job cannot answer");
        assert!(error.to_string().contains(WORKER_STOPPED), "{error}");
        assert!(
            runner.worker.is_none(),
            "the dead worker must be dropped so the next run respawns"
        );

        // A fresh worker answers with the supervisor's own verdict, proving
        // the job was dispatched and a reply came back.
        let error = runner
            .run(RUN_CARGO_CHECK, &args)
            .await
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

    #[tokio::test]
    async fn model_mistakes_are_answered_and_infrastructure_failures_end_the_turn() {
        let mut runner = SandboxToolRunner {
            roots: AllowedRoots {
                worktree: PathBuf::from("/unused/worktree"),
                temp: PathBuf::from("/unused/temp"),
            },
            toolchain: Toolchain {
                cargo: PathBuf::from("/unused/bin/cargo"),
                rustc: PathBuf::from("/unused/bin/rustc"),
            },
            limits: RunnerLimits::default(),
            resources: ResourceLimits::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
        };
        for (tool, args) in [
            (RUN_CARGO_TEST, json!({"package": 7})),
            (RUN_CARGO_CHECK, json!({"package": "a", "extra": true})),
            ("rm_rf", json!({})),
        ] {
            let answer = runner.run(tool, &args).await.expect("an error result");
            assert_eq!(answer["isError"], true, "{answer}");
        }
        assert!(
            runner.worker.is_none(),
            "a refused call must not start a job"
        );

        let escape = || {
            Err(SandboxError::PathEscape {
                path: PathBuf::from("/etc"),
            })
        };
        assert_eq!(
            job_result(RUN_CARGO_CHECK, true, escape()).expect("the model chose this path")["isError"],
            true
        );
        job_result(RUN_CARGO_CHECK, false, escape()).expect_err("the configured roots are wrong");
        job_result(
            RUN_CARGO_CHECK,
            true,
            Err(SandboxError::Isolation {
                message: "no namespace".into(),
            }),
        )
        .expect_err("a broken sandbox is not the model's mistake");
    }

    #[test]
    fn printed_secrets_reach_neither_the_model_nor_the_log() {
        let key = "AKIAYRWQG5EJLPZLBYNP";
        let result = "test result: ok. 3 passed; 0 failed; 0 ignored";
        // Place one key across the truncation cut, where half of it would survive.
        let filler = "x".repeat(SANDBOX_STREAM_OUTPUT_LIMIT_BYTES / 3 - 20);
        let value = outcome_json(&JobOutcome {
            status: JobStatus::Succeeded,
            exit_code: Some(0),
            stdout: format!("{filler} key={key} {}\n{result}\n", "y ".repeat(20_000)),
            stderr: format!("AWS_ACCESS_KEY_ID={key}\nerror[E0308]: mismatched types\n"),
            duration_millis: 1,
            process_group: None,
        });
        assert!(!value.to_string().contains("AKIA"), "{}", value["stderr"]);
        assert!(
            value["stdout"]
                .as_str()
                .is_some_and(|text| text.contains(result))
        );
        assert_eq!(
            value["stderr"],
            "AWS_ACCESS_KEY_ID=REDACTED\nerror[E0308]: mismatched types\n"
        );
    }

    #[test]
    fn outcome_json_bounds_noisy_stdout_and_stderr_while_keeping_tails_and_test_summaries() {
        let head_stdout = "running 200 tests\ntest alpha ... ok\n";
        let middle_noise = "noisy output line from cargo test\n".repeat(1_500);
        let mid_summary = "test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s\n";
        let tail_stdout = "test zeta ... FAILED\nfailures:\n    zeta\ntest result: FAILED. 199 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.23s\n";
        let stdout = format!("{head_stdout}{middle_noise}{mid_summary}{middle_noise}{tail_stdout}");

        let head_stderr = "   Compiling huge-crate v0.1.0\n";
        let warning_spam = "warning: unused variable `x`\n".repeat(2_000);
        let tail_stderr = "error[E0308]: mismatched types\n  --> src/lib.rs:42:5\nerror: could not compile `huge-crate`\n";
        let stderr = format!("{head_stderr}{warning_spam}{tail_stderr}");

        let outcome = JobOutcome {
            status: JobStatus::Failed { code: Some(101) },
            exit_code: Some(101),
            stdout,
            stderr,
            duration_millis: 1_234,
            process_group: Some(42),
        };
        let value = outcome_json(&outcome);
        assert_eq!(value["status"], "failed");
        assert_eq!(value["exit_code"], 101);
        assert_eq!(value["duration_millis"], 1_234);
        assert_eq!(value["process_group"], 42);

        let bounded_stdout = value["stdout"].as_str().expect("stdout string");
        let bounded_stderr = value["stderr"].as_str().expect("stderr string");
        assert!(bounded_stdout.len() <= SANDBOX_STREAM_OUTPUT_LIMIT_BYTES);
        assert!(bounded_stderr.len() <= SANDBOX_STREAM_OUTPUT_LIMIT_BYTES);
        assert!(bounded_stdout.contains("running 200 tests"));
        assert!(bounded_stdout.contains("... [truncated "));
        assert!(bounded_stdout.contains(mid_summary.trim()));
        assert!(bounded_stdout.contains("test zeta ... FAILED"));
        assert!(bounded_stderr.contains("Compiling huge-crate"));
        assert!(bounded_stderr.contains("... [truncated "));
        assert!(bounded_stderr.contains("error[E0308]: mismatched types"));
    }
}
