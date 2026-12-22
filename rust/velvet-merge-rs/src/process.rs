use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::time::timeout;

const MAX_OUTPUT: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
pub struct Failed {
    command: &'static str,
    command_line: String,
    reason: Failure,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.reason {
            Failure::Status(_) => write!(
                f,
                "Command failed: {}\n{}",
                self.command_line,
                String::from_utf8_lossy(&self.stderr)
            ),
            _ => write!(f, "command {} failed: {}", self.command, self.reason),
        }
    }
}

impl std::error::Error for Failed {}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Status(std::process::ExitStatus),
    #[error("timed out after {0:?}")]
    Timeout(Duration),
    #[error("{0}; process cleanup also failed: {1}")]
    Cleanup(Box<Failure>, io::Error),
}

impl Failed {
    fn new(command: &'static str, command_line: String, reason: Failure) -> Self {
        Self {
            command,
            command_line,
            reason,
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }

    pub fn report_tail(&self) -> String {
        let stdout = String::from_utf8_lossy(&self.stdout);
        let stderr = String::from_utf8_lossy(&self.stderr);
        let combined = format!("{stdout}\n{stderr}");
        let message = combined.trim();
        if message.is_empty() {
            return format!("Error: {self}");
        }
        let start = message
            .rmatch_indices('\n')
            .nth(59)
            .map_or(0, |(separator, _)| separator + 1);
        message[start..].to_owned()
    }
}

async fn capture(reader: impl AsyncRead + Unpin, out: &mut Vec<u8>) -> io::Result<()> {
    let size = reader.take(MAX_OUTPUT + 1).read_to_end(out).await?;
    if u64::try_from(size).map_or(true, |size| size > MAX_OUTPUT) {
        return Err(io::Error::other("command output exceeds 256 MiB"));
    }
    Ok(())
}

pub async fn run(
    program: &'static str,
    args: &[&str],
    cwd: &Path,
    scratch: &Path,
    limit: Duration,
) -> Result<String, Failed> {
    let command_line = std::iter::once(program)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env("TMPDIR", scratch)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| Failed::new(program, command_line.clone(), error.into()))?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Failed::new(
            program,
            command_line,
            io::Error::other("missing child pipe").into(),
        ));
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let completed = timeout(limit, async {
        tokio::try_join!(
            child.wait(),
            capture(stdout, &mut out),
            capture(stderr, &mut err)
        )
    })
    .await;
    let reason = match completed {
        Ok(Ok((status, (), ()))) if status.success() => {
            return Ok(String::from_utf8_lossy(&out).trim().to_owned());
        }
        Ok(Ok((status, (), ()))) => Failure::Status(status),
        pending => {
            let failure = match pending {
                Ok(Err(error)) => Failure::Io(error),
                _ => Failure::Timeout(limit),
            };
            match child.kill().await {
                Ok(()) => failure,
                Err(error) => Failure::Cleanup(Box::new(failure), error),
            }
        }
    };
    Err(Failed {
        command: program,
        command_line,
        reason,
        stdout: out,
        stderr: err,
    })
}

/// Whether any of this user's git processes works inside `directory`. A git
/// child can outlive the worker that started it.
pub fn git_running_in(directory: &Path) -> io::Result<bool> {
    for entry in std::fs::read_dir("/proc")? {
        let process = entry?.path();
        // Other entries, and processes that have just ended, have no `comm`.
        let Ok(name) = std::fs::read(process.join("comm")) else {
            continue;
        };
        if !name.starts_with(b"git") {
            continue;
        }
        match std::fs::read_link(process.join("cwd")) {
            Ok(cwd) if cwd.starts_with(directory) => return Ok(true),
            Ok(_) => {}
            // Gone, or another user's: neither is a child of this worker.
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}
