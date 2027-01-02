use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use super::super::MaterializeError;
use super::io_error;
use crate::sandbox::ResourceLimits;
use crate::sandbox::bwrap::{ensure_isolated_root, merged_usr_symlinks};

const BWRAP: &str = "/usr/bin/bwrap";
const GIT: &str = "/usr/bin/git";
const PRLIMIT: &str = "/usr/bin/prlimit";
const CHOOM: &str = "/usr/bin/choom";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const OUTPUT_LIMIT: usize = 64 * 1024;

pub(super) struct Limits {
    resources: ResourceLimits,
}

impl Limits {
    pub(super) fn new() -> Result<Self, MaterializeError> {
        ensure_isolated_root().map_err(sandbox_error)?;
        let resources = ResourceLimits::new(2 * 1024 * 1024 * 1024, 64, 64 * 1024 * 1024)
            .map_err(sandbox_error)?;
        Ok(Self { resources })
    }
}

pub(super) fn open_workspace(workspace: &Path) -> Result<File, MaterializeError> {
    openat2(
        CWD,
        workspace,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map(File::from)
    .map_err(|error| io_error("workspace open", error))
}

pub(super) async fn run_git(
    mirror: &Path,
    workspace: &Path,
    limits: &Limits,
    args: &[&str],
) -> Result<Vec<u8>, MaterializeError> {
    let workspace_file = open_workspace(workspace)?;
    let mut command = confined_git(Some(mirror), workspace_file, &limits.resources);
    command.args(args);
    run_bounded(&mut command).await
}

pub(super) async fn run_workspace_git(
    workspace: &Path,
    limits: &Limits,
    args: &[&str],
) -> Result<Vec<u8>, MaterializeError> {
    let workspace = open_workspace(workspace)?;
    let mut command = confined_git(None, workspace, &limits.resources);
    command.args(args);
    run_bounded(&mut command).await
}

fn confined_git(mirror: Option<&Path>, workspace: File, limits: &ResourceLimits) -> Command {
    let mut command = Command::new(BWRAP);
    command
        .kill_on_drop(true)
        .env_clear()
        .current_dir("/")
        .process_group(0)
        .stdin(Stdio::from(workspace))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.args([
        "--unshare-all",
        "--cap-drop",
        "ALL",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--size",
        &limits.tmpfs_bytes().to_string(),
        "--tmpfs",
        "/dev/shm",
        "--remount-ro",
        "/dev",
        "--size",
        &limits.tmpfs_bytes().to_string(),
        "--tmpfs",
        "/tmp",
        "--ro-bind",
        "/usr",
        "/usr",
    ]);
    for (target, link) in merged_usr_symlinks() {
        command.arg("--symlink").arg(target).arg(link);
    }
    if let Some(mirror) = mirror {
        command.arg("--ro-bind").arg(mirror).arg("/mirror");
    }
    command.args([
        "--bind-fd",
        "0",
        "/workspace",
        "--remount-ro",
        "/",
        "--chdir",
        "/workspace",
    ]);
    for (name, value) in git_environment() {
        command.arg("--setenv").arg(name).arg(value);
    }
    command
        .arg("--")
        .arg(PRLIMIT)
        .arg(format!("--as={}", limits.memory_bytes()))
        .arg(format!("--nproc={}", limits.tasks()))
        .args([
            "--core=0",
            "--nofile=1024",
            "--cpu=120",
            "--fsize=1073741824",
            "--",
        ])
        .arg(CHOOM)
        .args(["--adjust=1000", "--", GIT, "--no-pager"]);
    for (name, value) in git_config() {
        command.arg("-c").arg(format!("{name}={value}"));
    }
    command
}

fn git_environment() -> [(&'static str, &'static str); 12] {
    [
        ("PATH", "/usr/bin"),
        ("HOME", "/tmp"),
        ("TMPDIR", "/tmp"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_SYSTEM", "/dev/null"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_ATTR_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ALLOW_PROTOCOL", "file"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
        ("GIT_OPTIONAL_LOCKS", "0"),
    ]
}

fn git_config() -> [(&'static str, &'static str); 10] {
    [
        ("core.hooksPath", "/dev/null"),
        ("core.fsmonitor", "false"),
        ("core.untrackedCache", "false"),
        ("core.attributesFile", "/dev/null"),
        ("core.excludesFile", "/dev/null"),
        ("diff.external", ""),
        ("credential.helper", ""),
        ("submodule.recurse", "false"),
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
    ]
}

struct ProcessGroup(Option<i32>);

impl ProcessGroup {
    fn new(child: &Child) -> Self {
        Self(child.id().and_then(|id| i32::try_from(id).ok()))
    }

    fn stop(&mut self) {
        if let Some(pid) = self.0.take().and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run_bounded(command: &mut Command) -> Result<Vec<u8>, MaterializeError> {
    let mut child = command
        .spawn()
        .map_err(|error| io_error("confined Git start", error))?;
    let mut group = ProcessGroup::new(&child);
    let result = tokio::time::timeout(COMMAND_TIMEOUT, collect_output(&mut child)).await;
    let output = match result {
        Ok(Ok(output)) => {
            group.disarm();
            output
        }
        Ok(Err(error)) => {
            group.stop();
            let _ = child.wait().await;
            return Err(error);
        }
        Err(_) => {
            group.stop();
            let _ = child.wait().await;
            return Err(MaterializeError::Git(
                "confined Git command timed out".to_owned(),
            ));
        }
    };
    if !output.status.success() {
        return Err(MaterializeError::Git(format!(
            "confined Git command failed: {}",
            diagnostic(&output.stderr)
        )));
    }
    Ok(output.stdout)
}

struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    status: std::process::ExitStatus,
}

async fn collect_output(child: &mut Child) -> Result<Output, MaterializeError> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| git_error("confined Git stdout is unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| git_error("confined Git stderr is unavailable"))?;
    let (stdout, stderr) = tokio::join!(read_limited(stdout), read_tail(stderr));
    let stdout = stdout.map_err(|error| io_error("confined Git stdout", error))?;
    let stderr = stderr.map_err(|error| io_error("confined Git stderr", error))?;
    if stdout.len() > OUTPUT_LIMIT {
        return Err(git_error("confined Git output exceeded its limit"));
    }
    let status = child
        .wait()
        .await
        .map_err(|error| io_error("confined Git wait", error))?;
    Ok(Output {
        stdout,
        stderr,
        status,
    })
}

async fn read_limited<R: tokio::io::AsyncRead + Unpin>(reader: R) -> io::Result<Vec<u8>> {
    let limit = u64::try_from(OUTPUT_LIMIT.saturating_add(1)).map_err(io::Error::other)?;
    let mut bytes = Vec::with_capacity(4096);
    reader.take(limit).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

async fn read_tail<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> io::Result<Vec<u8>> {
    let mut tail = std::collections::VecDeque::with_capacity(OUTPUT_LIMIT);
    let mut buffer = [0u8; 4096];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 { break; }
        let excess = tail.len().saturating_add(count).saturating_sub(OUTPUT_LIMIT);
        tail.drain(..excess);
        tail.extend(&buffer[..count]);
    }
    Ok(tail.into())
}

fn diagnostic(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let suffix: String = text.chars().rev()
        .filter(|character| !character.is_control())
        .take(256)
        .collect();
    suffix.chars().rev().collect()
}

fn git_error(message: &str) -> MaterializeError {
    MaterializeError::Git(message.to_owned())
}

fn sandbox_error(error: crate::sandbox::SandboxError) -> MaterializeError {
    MaterializeError::Git(format!("confined checkout unavailable: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_command_reports_the_end_of_long_stderr() {
        let mut command = Command::new("/usr/bin/sh");
        command.args(["-c", "head -c 70000 /dev/zero | tr '\\0' x >&2; printf ' final-cause' >&2; exit 1"])
            .stdout(Stdio::piped()).stderr(Stdio::piped());
        let error = run_bounded(&mut command).await.expect_err("command fails");
        let message = error.to_string();
        assert!(message.ends_with("final-cause"));
        assert!(message.len() < 400);
    }

    #[test]
    fn diagnostics_are_bounded_and_single_line() {
        let message = diagnostic(b"first\nsecond\0third");
        assert_eq!(message, "firstsecondthird");
        assert!(diagnostic("x".repeat(1024).as_bytes()).len() <= 256);
    }
}
