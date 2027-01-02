use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

use rustix::fs::{self, CWD, FlockOperation, Mode, OFlags, ResolveFlags};
use rustix::process::{Pid, Signal, kill_process_group};
use scarlett_flow::engine::{Outcome, Status};
use scarlett_flow::limits::MAX_PAYLOAD_BYTES;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use super::remote::{RemoteFailure, RemoteLauncher, RemoteOutcome};
use super::{Job, Repeat, Signals, StepInput, StepKind, failure, remote, results};
use crate::sandbox::bwrap;

mod frozen_tree;
pub(crate) mod stage_finish;
mod verdict;
#[cfg(test)]
mod checkpoint_tests;
#[cfg(test)]
mod secret_tests;

const ROOT: &str = "/workspace";
pub(super) const PROCESS_DEADLINE: Duration = Duration::from_secs(900);
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
type StepResult<T> = Result<T, &'static str>;

const MAX_FLOCK_RETRIES: u32 = 120_000;

pub struct Process {
    launcher: Option<Arc<dyn RemoteLauncher>>,
}

impl Process {
    pub fn new(launcher: Option<Arc<dyn RemoteLauncher>>) -> Self {
        Self { launcher }
    }
}

pub struct Judge {
    base: String,
    tools: bwrap::JudgeTools,
    deadline: Duration,
}

impl Judge {
    pub fn new(
        binary: &Path,
        base: String,
        assets: &Path,
        scratch: Option<PathBuf>,
        timeout_secs: Option<u64>,
    ) -> Result<Self, &'static str> {
        if !scarlett_flow::check::is_commit_id(&base) {
            return Err("judge base must be a full commit id");
        }
        let deadline = match timeout_secs {
            None => PROCESS_DEADLINE,
            Some(seconds @ 1..=3600) => Duration::from_secs(seconds),
            Some(_) => return Err("judge deadline must be 1 to 3600 seconds"),
        };
        let tools = bwrap::JudgeTools::load(binary, assets, scratch)?;
        assert!(scarlett_flow::check::is_commit_id(&base));
        assert!(deadline <= Duration::from_secs(3600));
        Ok(Self {
            base,
            tools,
            deadline,
        })
    }
}

impl StepKind for Process {
    const NAME: &'static str = "process";
    const REPEAT: Repeat = Repeat::Never;

    async fn run(&self, input: StepInput, signals: Signals) -> Outcome {
        self.run_with_environment(input, signals, &BTreeMap::new())
            .await
    }
}

impl Process {
    pub async fn run_with_environment(
        &self,
        input: StepInput,
        signals: Signals,
        environment: &BTreeMap<String, String>,
    ) -> Outcome {
        self.run_with_checkpoint(input, signals, environment, false).await
    }

    pub(super) async fn run_with_checkpoint(
        &self,
        input: StepInput,
        signals: Signals,
        environment: &BTreeMap<String, String>,
        checkpoint: bool,
    ) -> Outcome {
        self.run_with_secrets(input, signals, environment, checkpoint, None).await
    }

    pub(super) async fn run_with_secrets(
        &self,
        input: StepInput,
        signals: Signals,
        environment: &BTreeMap<String, String>,
        checkpoint: bool,
        secrets: Option<&crate::api_vault::run_secrets::RunSecrets>,
    ) -> Outcome {
        let mut environment = environment.clone();
        let masker = match super::worker::command_secrets::resolve(&input.job.config, &mut environment, secrets).await {
            Ok(masker) => masker,
            Err(error) => return error,
        };
        let result = self.run_resolved(input, signals, &environment, checkpoint).await;
        super::worker::command_secrets::mask(result, masker.as_ref())
    }

    async fn run_resolved(
        &self,
        input: StepInput,
        signals: Signals,
        environment: &BTreeMap<String, String>,
        checkpoint: bool,
    ) -> Outcome {
        if let Some(launcher) = &self.launcher {
            match launch(launcher, &input, &signals, environment).await {
                Ok(output) => return remote_outcome(output),
                Err(RemoteFailure::LocalSelected) => {}
                Err(error) => return failure(error.class()),
            }
        }
        let stage = checkpoint.then_some(crate::api_runs::stage_checkpoints::StageAttempt {
            run_id: input.key.run_id,
            execution: input.key.execution,
            firing: input.key.firing,
            attempt: input.key.attempt,
        });
        outcome(process_stage(&input.job, &signals, environment, stage).await)
    }
}

impl Process {
    pub(super) async fn run_stage(
        &self, input: StepInput, signals: Signals, environment: &BTreeMap<String, String>,
        run: stage_finish::RunWorkspace, capture: &mut Option<crate::api_runs::stage_checkpoints::Capture>,
        secrets: Option<&crate::api_vault::run_secrets::RunSecrets>, pool: &sqlx::PgPool,
    ) -> Outcome {
        let mut environment = environment.clone();
        let masker = match super::worker::command_secrets::resolve(&input.job.config, &mut environment, secrets).await {
            Ok(masker) => masker,
            Err(error) => return error,
        };
        let environment = &environment;
        if let Some(launcher) = &self.launcher {
            match launch(launcher, &input, &signals, environment).await {
                Ok(output) => return super::worker::command_secrets::mask(remote_outcome(output), masker.as_ref()),
                Err(RemoteFailure::LocalSelected) => {}
                Err(error) => return failure(error.class()),
            }
        }
        let Ok(path) = workspace_path(&input.job) else { return failure("workspace_checkpoint_failed"); };
        let Ok(workspace) = lock_workspace(path, FlockOperation::NonBlockingLockExclusive, &signals).await else {
            return failure("workspace_checkpoint_failed");
        };
        let result = execute_process(&input.job, &signals, environment, &workspace).await;
        let Some(stage_id) = input.job.stage_id.clone() else { return failure("workspace_checkpoint_failed"); };
        let message = match input.job.config.get("checkpoint_message") {
            Some(value) => match value.as_str() { Some(value) => Some(value), None => return failure("workspace_checkpoint_failed") },
            None => None,
        };
        let outcome = super::worker::command_secrets::mask(outcome(result), masker.as_ref());
        let body = match results::finish(input.key, outcome.clone()) {
            Ok(body) => body,
            Err(_) => return failure("uncertain"),
        };
        match tokio::time::timeout(Duration::from_secs(125), run.capture(pool, path, &workspace, stage_id, input.key, input.claim_no, message, &body, environment)).await {
            Ok(Ok(record)) => *capture = Some(record),
            Ok(Err(class)) => return failure(class),
            Err(_) => return failure("uncertain"),
        }
        outcome
    }
}

async fn launch(
    launcher: &Arc<dyn RemoteLauncher>,
    input: &StepInput,
    signals: &Signals,
    environment: &BTreeMap<String, String>,
) -> Result<RemoteOutcome, RemoteFailure> {
    let mut command = remote::command(input.key.run_id, &input.job.config, environment)
        .map_err(RemoteFailure::Permanent)?;
    command.cancel = signals.cancel.clone();
    command.kill = signals.kill.clone();
    let mut work = launcher.launch(command);
    tokio::select! {
        biased;
        () = signals.kill.cancelled() => Err(RemoteFailure::Killed),
        () = signals.cancel.cancelled() => Err(RemoteFailure::Cancelled),
        result = &mut work => result,
    }
}

impl StepKind for Judge {
    const NAME: &'static str = "judge";
    const REPEAT: Repeat = Repeat::Safe;

    async fn run(&self, input: StepInput, signals: Signals) -> Outcome {
        match judge(self, &input.job, &signals).await {
            Ok(result) => result,
            Err(class) => failure(class),
        }
    }
}

fn workspace_path(job: &Job) -> StepResult<&Path> {
    let path = Path::new(job.workspace.as_deref().ok_or("workspace")?);
    if !path.is_absolute()
        || path.parent().is_none()
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err("workspace");
    }
    assert!(path.is_absolute());
    assert!(path.components().all(|c| c != Component::ParentDir));
    Ok(path)
}

async fn lock_workspace(path: &Path, lock: FlockOperation, signals: &Signals) -> StepResult<File> {
    let file = File::from(
        fs::openat2(
            CWD,
            path,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| "workspace")?,
    );
    for _ in 0..MAX_FLOCK_RETRIES {
        match fs::flock(&file, lock) {
            Ok(()) => return Ok(file),
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {}
            Err(_) => return Err("workspace"),
        }
        tokio::select! {
            _ = signals.cancel.cancelled() => return Err("cancelled"),
            _ = signals.kill.cancelled() => return Err("killed"),
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    }
    Err("workspace")
}

fn sandbox_cwd(workspace: &File, requested: &str) -> StepResult<PathBuf> {
    let relative = Path::new(requested);
    if relative.is_absolute() || relative.components().any(|c| c == Component::ParentDir) {
        return Err("process_config");
    }
    let _directory = fs::openat2(
        workspace,
        relative,
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_| "process_config")?;
    assert!(!relative.is_absolute());
    assert!(relative.components().all(|c| c != Component::ParentDir));
    let joined = Path::new(ROOT).join(relative);
    assert!(joined.starts_with(ROOT));
    Ok(joined)
}

fn command(
    workspace: &File,
    cwd: &Path,
    tools: Option<&bwrap::JudgeRun<'_>>,
    environment: &BTreeMap<String, String>,
) -> StepResult<Command> {
    assert!(cwd.is_absolute());
    let pinned = workspace.try_clone().map_err(|_| "workspace")?;
    let built = bwrap::flow_command(pinned, cwd, tools, environment).map_err(|_| "sandbox")?;
    assert!(!built.as_std().get_program().is_empty());
    Ok(built)
}

pub(super) fn text(value: &Value) -> StepResult<&str> {
    let result = value
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or("process_config")?;
    assert!(!result.contains('\0'));
    Ok(result)
}

fn process_environment(
    config: &Value,
    environment: &BTreeMap<String, String>,
) -> StepResult<BTreeMap<String, String>> {
    remote::environment(config, environment)
}
fn process_args(child: &mut Command, config: &Value) -> StepResult<()> {
    let program = text(config.get("command").ok_or("process_config")?)?;
    if program.trim().is_empty() || !results::safe(config) {
        return Err("process_config");
    }
    assert!(!program.trim().is_empty());
    assert!(results::safe(config));
    let args = config.get("args");
    if let Some(shell) = config.get("shell") {
        let shell = text(shell)?;
        if shell.is_empty() || shell.starts_with('-') || shell.contains('=') {
            return Err("process_config");
        }
        assert!(!shell.is_empty());
        child.args([shell, "-c", program, shell]);
    } else if args.is_some() {
        if program.starts_with('-') || program.contains('=') {
            return Err("process_config");
        }
        child.arg(program);
    } else {
        child.args(["/usr/bin/sh", "-c", program]);
    }
    if let Some(args) = args {
        for arg in args.as_array().ok_or("process_config")? {
            child.arg(text(arg)?);
        }
    }
    Ok(())
}

#[cfg(test)]
async fn process(
    job: &Job,
    signals: &Signals,
    environment: &BTreeMap<String, String>,
    checkpoint: bool,
) -> StepResult<Output> {
    let stage = checkpoint.then_some(crate::api_runs::stage_checkpoints::StageAttempt {
        run_id: uuid::Uuid::nil(), execution: 0, firing: 0, attempt: 0,
    });
    process_stage(job, signals, environment, stage).await
}

async fn process_stage(
    job: &Job,
    signals: &Signals,
    environment: &BTreeMap<String, String>,
    checkpoint: Option<crate::api_runs::stage_checkpoints::StageAttempt>,
) -> StepResult<Output> {
    let path = workspace_path(job)?;
    let lock = if checkpoint.is_some() {
        FlockOperation::NonBlockingLockExclusive
    } else {
        FlockOperation::NonBlockingLockShared
    };
    let workspace = lock_workspace(path, lock, signals).await?;
    let output = execute_process(job, signals, environment, &workspace).await?;
    if let Some(stage) = checkpoint {
        let message = match job.config.get("checkpoint_message") {
            Some(value) => Some(value.as_str().ok_or("workspace_checkpoint_failed")?),
            None => None,
        };
        checkpoint_after_process(signals, async {
            crate::api_runs::git_materializer::checkpoint_with_identity(path, stage, message, git_identity(environment)).await.map(|_| ())
        }).await?;
    }
    Ok(output)
}

fn git_identity(environment: &BTreeMap<String, String>) -> Option<(&str, &str)> {
    Some((environment.get("GIT_AUTHOR_NAME")?.as_str(), environment.get("GIT_AUTHOR_EMAIL")?.as_str()))
}

async fn execute_process(job: &Job, signals: &Signals, environment: &BTreeMap<String, String>, workspace: &File) -> StepResult<Output> {
    let cwd = match job.config.get("cwd") {
        Some(value) => sandbox_cwd(&workspace, text(value)?)?,
        None => PathBuf::from(ROOT),
    };
    let variables = process_environment(&job.config, environment)?;
    let mut child = command(&workspace, &cwd, None, &variables)?;
    process_args(&mut child, &job.config)?;
    execute(child, signals, MAX_PAYLOAD_BYTES, PROCESS_DEADLINE).await
}

async fn checkpoint_after_process<E>(
    signals: &Signals,
    checkpoint: impl Future<Output = Result<(), E>>,
) -> StepResult<()> {
    tokio::select! {
        biased;
        () = signals.kill.cancelled() => Err("uncertain"),
        () = signals.cancel.cancelled() => Err("uncertain"),
        result = checkpoint => result.map_err(|_| "checkpoint"),
    }
}

fn exact_commit(config: &Value) -> StepResult<&str> {
    if !config
        .as_object()
        .is_some_and(|settings| settings.len() == 1)
    {
        return Err("judge_config");
    }
    config
        .get("commit")
        .and_then(Value::as_str)
        .filter(|s| scarlett_flow::check::is_commit_id(s))
        .ok_or("commit")
        .inspect(|commit| {
            assert!(scarlett_flow::check::is_commit_id(commit));
            assert!(
                config
                    .as_object()
                    .is_some_and(|settings| settings.len() == 1)
            );
        })
}

async fn check_head(workspace: &File, expected: &str, signals: &Signals) -> StepResult<()> {
    assert!(scarlett_flow::check::is_commit_id(expected));
    let mut git = command(workspace, Path::new(ROOT), None, &BTreeMap::new())?;
    git.args([
        "/usr/bin/git",
        "--no-replace-objects",
        "--git-dir=/workspace/.git",
        "--work-tree=/workspace",
        "rev-parse",
        "--verify",
        "HEAD^{commit}",
    ]);
    let output = execute(git, signals, MAX_PAYLOAD_BYTES, PROCESS_DEADLINE).await?;
    if output.status.success()
        && output
            .stdout
            .strip_suffix(b"\n")
            .is_some_and(|head| head.eq_ignore_ascii_case(expected.as_bytes()))
    {
        Ok(())
    } else {
        Err("commit")
    }
}

async fn judge(service: &Judge, job: &Job, signals: &Signals) -> StepResult<Outcome> {
    assert!(scarlett_flow::check::is_commit_id(&service.base));
    assert!(!service.deadline.is_zero());
    let commit = exact_commit(&job.config)?;
    let path = workspace_path(job)?;
    let workspace = lock_workspace(path, FlockOperation::NonBlockingLockExclusive, signals).await?;
    frozen_tree::check(&workspace, commit, signals).await?;
    let run = service.tools.prepare(path)?;
    let mut child = command(&workspace, Path::new(ROOT), Some(&run), &BTreeMap::new())?;
    child.args([
        "/titania-check",
        "judge",
        "--scope",
        "release",
        "--emit",
        "json",
        "--base",
        &service.base,
        "--head",
        commit,
    ]);
    let output = execute(child, signals, verdict::MAX_REPORT_BYTES, service.deadline).await;
    run.cleanup().await?;
    let output = output?;
    assert!(verdict::MAX_REPORT_BYTES > 0);
    frozen_tree::check(&workspace, commit, signals).await?;
    verdict::project(&service.base, commit, &output)
}

async fn execute(
    mut command: Command,
    signals: &Signals,
    limit: usize,
    deadline: Duration,
) -> StepResult<Output> {
    if signals.kill.is_cancelled() {
        return Err("killed");
    }
    if signals.cancel.is_cancelled() {
        return Err("cancelled");
    }
    assert!(limit > 0);
    assert!(!deadline.is_zero());
    command.process_group(0);
    let mut child = command.spawn().map_err(|_| "spawn")?;
    let result = tokio::select! {
        biased;
        _ = signals.kill.cancelled() => Err("killed"),
        _ = signals.cancel.cancelled() => Err("cancelled"),
        _ = tokio::time::sleep(deadline) => Err("timeout"),
        result = capture(&mut child, limit) => result,
    };
    if result.is_err() {
        let group = child.id().and_then(|id| match i32::try_from(id) {
            Ok(id) => Pid::from_raw(id),
            Err(_) => None,
        });
        if let Some(group) = group {
            let _ = kill_process_group(group, Signal::KILL);
        }
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    result
}

async fn capture(child: &mut Child, limit: usize) -> StepResult<Output> {
    let mut out = child.stdout.take().ok_or("sandbox_execution")?;
    let mut err = child.stderr.take().ok_or("sandbox_execution")?;
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (mut out_done, mut err_done) = (false, false);
    for _ in 0..limit.saturating_add(2) {
        if out_done && err_done {
            return captured_output(child, stdout, stderr).await;
        }
        let before = stdout.len().saturating_add(stderr.len());
        tokio::select! {
            n = out.read_buf(&mut stdout), if !out_done => out_done = n.map_err(|_| "sandbox_execution")? == 0,
            n = err.read_buf(&mut stderr), if !err_done => err_done = n.map_err(|_| "sandbox_execution")? == 0,
        }
        if stdout.len().saturating_add(stderr.len()) > limit {
            return Err("output_limit");
        }
        if stdout.len().saturating_add(stderr.len()) > before {
            super::worker::output();
        }
        assert!(stdout.len() <= limit);
        assert!(stderr.len() <= limit);
    }
    if out_done && err_done {
        return captured_output(child, stdout, stderr).await;
    }
    Err("output_limit")
}

async fn captured_output(
    child: &mut Child,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
) -> StepResult<Output> {
    let status = child.wait().await.map_err(|_| "sandbox_execution")?;
    if !status.success() && stderr.starts_with(b"bwrap:") {
        return Err("sandbox");
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn remote_outcome(output: RemoteOutcome) -> Outcome {
    let succeeded = output.exit_code == Some(0);
    let status = if succeeded {
        Status::Success
    } else {
        Status::Failure
    };
    let mut outcome = Outcome::new(
        status,
        json!({
            "stdout": String::from_utf8_lossy(&output.stdout),
            "stderr": String::from_utf8_lossy(&output.stderr),
            "code": output.exit_code,
        }),
    );
    if !succeeded {
        outcome.class = Some(Process::NAME.to_owned());
    }
    outcome
}

fn outcome(result: StepResult<Output>) -> Outcome {
    let output = match result {
        Ok(output) => output,
        Err(error) => return failure(error),
    };
    let status = if output.status.success() {
        Status::Success
    } else {
        Status::Failure
    };
    let mut outcome = Outcome::new(
        status,
        json!({
            "stdout": String::from_utf8_lossy(&output.stdout),
            "stderr": String::from_utf8_lossy(&output.stderr),
            "code": output.status.code(),
        }),
    );
    if !output.status.success() {
        outcome.class = Some(Process::NAME.to_owned());
    }
    assert_eq!(outcome.class.is_some(), !output.status.success());
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;
    use std::os::unix::fs::symlink;

    fn job(path: &Path, config: Value) -> Job {
        Job {
            kind: "process".to_owned(),
            node: "test".to_owned(),
            config,
            inputs: Vec::new(),
            generation: 0,
            scope: 0,
            workspace: path.to_str().map(str::to_owned),
            stage_id: None,
        }
    }

    #[tokio::test]
    async fn process_receives_run_identity_over_conflicting_step_environment() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        let root = tempfile::tempdir()?;
        let step = job(root.path(), json!({
            "command": "printf '%s|%s|%s|%s|%s' \"$GIT_AUTHOR_NAME\" \"$GIT_AUTHOR_EMAIL\" \"$GIT_COMMITTER_NAME\" \"$GIT_COMMITTER_EMAIL\" \"$OTHER\"",
            "env": {"GIT_AUTHOR_NAME":"old", "GIT_AUTHOR_EMAIL":"old", "GIT_COMMITTER_NAME":"old", "GIT_COMMITTER_EMAIL":"old", "OTHER":"kept"}
        }));
        let pinned = BTreeMap::from([
            ("GIT_AUTHOR_NAME".to_owned(), "Run Author".to_owned()),
            ("GIT_AUTHOR_EMAIL".to_owned(), "run@example.invalid".to_owned()),
            ("GIT_COMMITTER_NAME".to_owned(), "Run Author".to_owned()),
            ("GIT_COMMITTER_EMAIL".to_owned(), "run@example.invalid".to_owned()),
        ]);
        let output = process(&step, &Signals::default(), &pinned, false).await?;
        assert!(output.status.success());
        assert_eq!(output.stdout, b"Run Author|run@example.invalid|Run Author|run@example.invalid|kept");
        Ok(())
    }

    #[tokio::test]
    async fn checkpoint_commit_contains_stage_identity_and_changes() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        crate::api_runs::git_materializer::initialize_empty(root.path()).await?;
        let stage = crate::api_runs::stage_checkpoints::StageAttempt {
            run_id: uuid::Uuid::new_v4(), execution: 2, firing: 17, attempt: 3,
        };
        let step = job(root.path(), json!({"command":"printf data > result.txt"}));
        let result = process_stage(&step, &Signals::default(), &BTreeMap::new(), Some(stage)).await?;
        assert!(result.status.success());
        let message = std::process::Command::new("git").current_dir(root.path())
            .args(["log", "-1", "--format=%B"]).output()?;
        assert!(message.status.success());
        let message = String::from_utf8(message.stdout)?;
        assert_eq!(message.trim_end(), format!("Record stage checkpoint\n\nStage execution 2, firing 17, attempt 3\n\nRun-Id: {}\nExecution: 2\nFiring: 17\nAttempt: 3", stage.run_id));
        let content = std::process::Command::new("git").current_dir(root.path())
            .args(["show", "HEAD:result.txt"]).output()?;
        assert!(content.status.success());
        assert_eq!(content.stdout, b"data");
        Ok(())
    }

    #[tokio::test]
    async fn checkpoint_preserves_existing_trailers_from_job_message() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        crate::api_runs::git_materializer::initialize_empty(root.path()).await?;
        let stage = crate::api_runs::stage_checkpoints::StageAttempt {
            run_id: uuid::Uuid::new_v4(), execution: 2, firing: 17, attempt: 3,
        };
        let step = job(root.path(), json!({"command":"printf data > result.txt", "checkpoint_message":"Changes\n\nReviewed-by: A"}));
        let output = process_stage(&step, &Signals::default(), &BTreeMap::new(), Some(stage)).await?;
        assert!(output.status.success());
        let output = std::process::Command::new("git").current_dir(root.path())
            .args(["log", "-1", "--format=%B"]).output()?;
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout)?.trim_end(), format!(
            "Changes\n\nReviewed-by: A\nRun-Id: {}\nExecution: 2\nFiring: 17\nAttempt: 3", stage.run_id));
        Ok(())
    }

    #[tokio::test]
    async fn dry_workspace_checkpoints_the_successful_process_output() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        crate::api_runs::git_materializer::initialize_empty(root.path()).await?;
        let step = job(root.path(), json!({"command":"printf 'checkpoint contents' > result.txt"}));
        let output = process(&step, &Signals::default(), &BTreeMap::new(), true).await?;
        assert!(output.status.success());
        let content = std::process::Command::new("git")
            .current_dir(root.path())
            .args(["show", "HEAD:result.txt"])
            .output()?;
        assert!(content.status.success());
        assert_eq!(content.stdout, b"checkpoint contents");
        Ok(())
    }

    #[tokio::test]
    async fn process_reports_checkpoint_failure_after_execution() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        let step = job(root.path(), json!({"command":"printf completed > result.txt"}));
        let result = outcome(process(&step, &Signals::default(), &BTreeMap::new(), true).await);
        assert_eq!(result.status, Status::Failure);
        assert_eq!(result.class.as_deref(), Some("checkpoint"));
        assert_eq!(std::fs::read(root.path().join("result.txt"))?, b"completed");
        Ok(())
    }

    #[tokio::test]
    async fn dry_workspace_checkpoints_a_failed_process_output() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        crate::api_runs::git_materializer::initialize_empty(root.path()).await?;
        let step = job(root.path(), json!({"command":"printf 'partial' > result.txt; exit 3"}));
        let output = process(&step, &Signals::default(), &BTreeMap::new(), true).await?;
        assert!(!output.status.success());
        let content = std::process::Command::new("git")
            .current_dir(root.path())
            .args(["show", "HEAD:result.txt"])
            .output()?;
        assert!(content.status.success());
        assert_eq!(content.stdout, b"partial");
        Ok(())
    }

    #[tokio::test]
    async fn dry_workspace_without_a_repository_fails_the_finish() -> Result<(), Box<dyn Error>> {
        bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        let step = job(root.path(), json!({"command":"printf 'partial' > result.txt"}));
        let result = outcome(process(&step, &Signals::default(), &BTreeMap::new(), true).await);
        assert_eq!(result.status, Status::Failure);
        assert_eq!(result.class.as_deref(), Some("checkpoint"));
        assert_eq!(std::fs::read(root.path().join("result.txt"))?, b"partial");
        Ok(())
    }

    #[test]
    fn rejects_revisions_and_graph_judge_commands() {
        for commit in [
            "HEAD",
            "abc",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "HEAD^{commit}",
        ] {
            assert!(exact_commit(&json!({"commit": commit})).is_err());
        }
        assert!(exact_commit(&json!({"commit": "a".repeat(40), "command": "true"})).is_err());
        assert!(exact_commit(&json!({"commit": "a".repeat(40), "base": "b".repeat(40)})).is_err());
        assert!(exact_commit(&json!({"commit": "a".repeat(40), "approve": "any"})).is_err());
        assert_eq!(
            exact_commit(&json!({"commit": "f".repeat(64)})).map(str::len),
            Ok(64)
        );
    }

    #[test]
    fn rejects_malformed_process_arguments_and_environment() {
        for config in [
            json!({"command":"echo", "args":"wrong"}),
            json!({"command":"echo", "args":[1]}),
            json!({"command":"echo", "args":["a\0b"]}),
            json!({"command":"bad\0command"}),
        ] {
            let mut child = Command::new("/usr/bin/bwrap");
            assert!(process_args(&mut child, &config).is_err());
        }
        for config in [
            json!({"command":"echo", "env":["A=B"]}),
            json!({"command":"echo", "env":{"A=B":"C"}}),
            json!({"command":"echo", "env":{"A":false}}),
            json!({"command":"echo", "env":{"1BAD":"C"}}),
            json!({"command":"echo", "env":{"LD_PRELOAD":"C"}}),
            json!({"command":"echo", "env":{"PATH":"/host/bin"}}),
            json!({"command":"echo", "env":{"BAD\0NAME":"C"}}),
            json!({"command":"echo", "env":{"GOOD":"a\0b"}}),
        ] {
            assert!(process_environment(&config, &BTreeMap::new()).is_err());
        }
        let mut variables = BTreeMap::new();
        for index in 0..=remote::MAX_ENVIRONMENT_VARIABLES {
            variables.insert(format!("VAR_{index}"), "value".to_owned());
        }
        let config = json!({"command":"echo", "env":{}});
        assert!(process_environment(&config, &variables).is_err());
        let mut variables = BTreeMap::new();
        variables.insert(
            "HUGE".to_owned(),
            "x".repeat(remote::MAX_ENVIRONMENT_BYTES),
        );
        assert!(process_environment(&config, &variables).is_err());
        let mut variables = BTreeMap::new();
        variables.insert("PATH".to_owned(), "/host/bin".to_owned());
        assert!(process_environment(&config, &variables).is_err());
        assert!(
            process_environment(&config, &BTreeMap::from([("A".to_owned(), "b".to_owned())]))
                .is_ok()
        );
    }

    #[test]
    fn cwd_rejects_absolute_parent_and_symlink_escape() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let workspace = File::open(dir.path())?;
        symlink("/", dir.path().join("out"))?;
        for path in ["/", "..", "nested/../..", "out/usr"] {
            assert!(sandbox_cwd(&workspace, path).is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn judge_requires_the_actual_checked_out_commit() -> Result<(), Box<dyn Error>> {
        if bwrap::ensure_isolated_root().is_err() {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let init = job(
            root.path(),
            json!({
                "command": "git init -q && git -c user.name=Test -c user.email=test@example.invalid commit -qm first --allow-empty && git rev-parse HEAD"
            }),
        );
        let signals = Signals::default();
        let output = process(&init, &signals, &BTreeMap::new(), false).await?;
        assert!(output.status.success());
        let head = std::str::from_utf8(&output.stdout)?.trim_end();
        let workspace = File::open(root.path())?;
        check_head(&workspace, head, &signals).await?;
        assert_eq!(
            check_head(&workspace, &"0".repeat(40), &signals).await,
            Err("commit")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_short_operator_deadline_stops_an_unfinished_child() -> Result<(), Box<dyn Error>> {
        let mut child = Command::new("/usr/bin/sleep");
        child
            .arg("30")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            execute(
                child,
                &Signals::default(),
                MAX_PAYLOAD_BYTES,
                Duration::from_millis(20),
            ),
        )
        .await?;
        assert!(matches!(result, Err("timeout")));
        Ok(())
    }

    #[tokio::test]
    async fn stderr_overflow_stops_the_child_without_waiting_for_stdout()
    -> Result<(), Box<dyn Error>> {
        if bwrap::ensure_isolated_root().is_err() {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let flood = job(
            root.path(),
            json!({"command":"head -c 300000 /dev/zero >&2"}),
        );
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            process(&flood, &Signals::default(), &BTreeMap::new(), false),
        )
        .await?;
        assert!(matches!(result, Err("output_limit")));
        Ok(())
    }

    #[tokio::test]
    async fn environment_values_stay_out_of_every_process_cmdline() -> Result<(), Box<dyn Error>> {
        if bwrap::ensure_isolated_root().is_err() {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let marker = "fb03-environment-marker-7f3c9a";
        let step = job(
            root.path(),
            json!({
                "command": "/usr/bin/sh",
                "args": ["-c", "printf '%s' \"$FB03_PROBE\"; sleep 0.3"],
                "env": {"FB03_PROBE": marker}
            }),
        );
        let running =
            tokio::spawn(
                async move { process(&step, &Signals::default(), &BTreeMap::new(), false).await },
            );
        let mut observed_sandbox = false;
        let mut leaked = false;
        while !running.is_finished() {
            for command in process_cmdlines() {
                leaked |= contains(&command, marker.as_bytes());
                observed_sandbox |= contains(&command, b"/usr/bin/bwrap");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let output = running.await??;
        assert!(observed_sandbox);
        assert!(!leaked);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, marker.as_bytes());
        Ok(())
    }

    fn process_cmdlines() -> Vec<Vec<u8>> {
        let mut cmdlines = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return cmdlines;
        };
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|byte| byte.is_ascii_digit())
            {
                continue;
            }
            if let Ok(command) = std::fs::read(entry.path().join("cmdline")) {
                cmdlines.push(command);
            }
        }
        cmdlines
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[tokio::test]
    async fn process_keeps_arguments_literal_and_writes_only_in_its_workspace()
    -> Result<(), Box<dyn Error>> {
        if bwrap::ensure_isolated_root().is_err() {
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("sub"))?;
        let step = job(
            root.path(),
            json!({
                "command": "/usr/bin/sh",
                "cwd": "sub",
                "args": ["-c", "test ! -e /etc/passwd && printf '%s:%s' \"$MY_VAR\" \"$1\" > out", "sh", "$(false)"],
                "env": {"MY_VAR": "a b"}
            }),
        );
        let signals = Signals::default();
        assert!(
            process(&step, &signals, &BTreeMap::new(), false)
                .await?
                .status
                .success()
        );
        let next = job(
            root.path(),
            json!({"command":"test -z \"$MY_VAR\" && cat sub/out"}),
        );
        let output = process(&next, &signals, &BTreeMap::new(), false).await?;
        assert!(output.status.success());
        assert_eq!(output.stdout, b"a b:$(false)");
        Ok(())
    }
}
