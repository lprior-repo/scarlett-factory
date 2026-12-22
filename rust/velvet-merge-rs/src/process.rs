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

/// A gate that did not run to its end. That says nothing about the change under
/// test: the cause is on this machine, and the same head can pass later.
#[derive(Debug, thiserror::Error)]
#[error("`moon ci` could not run, so nothing was judged: {0}")]
pub struct GateNotRun(String);

const DISK_FULL: [&str; 2] = ["No space left on device", "Disk quota exceeded"];

/// Reads the outcome of a gate: `None` when it passed, and the end of its
/// output when it ran and rejected the change.
pub fn gate_verdict(result: Result<String, Failed>) -> Result<Option<String>, GateNotRun> {
    let Err(failed) = result else {
        return Ok(None);
    };
    let Some(reason) = failed.not_run() else {
        return Ok(Some(failed.report_tail()));
    };
    let output = if failed.stdout.is_empty() && failed.stderr.is_empty() {
        String::new()
    } else {
        format!("\n{}", failed.report_tail())
    };
    Err(GateNotRun(format!("{reason}{output}")))
}

impl Failed {
    /// Why the command did not run to an end of its own, if it did not. A gate
    /// that hits a full disk still exits like a failed one, so its output counts.
    fn not_run(&self) -> Option<String> {
        let status = match &self.reason {
            Failure::Status(status) => status,
            Failure::Io(error) => return Some(format!("it could not be started or read: {error}")),
            reason => return Some(format!("it {reason}")),
        };
        // Shells report a missing command as 126 or 127, and a signal as 128 plus its number.
        match status.code() {
            None => return Some(format!("it was killed ({status})")),
            Some(126 | 127) => return Some(format!("it ended with {status}, so a command is missing or not executable")),
            Some(129..=192) => return Some(format!("it ended with {status}, so it was killed by a signal")),
            Some(_) => {}
        }
        [&self.stdout, &self.stderr]
            .iter()
            .any(|output| {
                let output = String::from_utf8_lossy(output);
                DISK_FULL.iter().any(|message| output.contains(message))
            })
            .then(|| format!("the disk is full ({status})"))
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

#[cfg(test)]
mod gate_verdict_tests {
    use super::{gate_verdict, run};
    use std::time::Duration;

    async fn shell(script: &str, limit: Duration) -> Result<Option<String>, String> {
        let directory = std::env::temp_dir();
        gate_verdict(run("sh", &["-c", script], &directory, &directory, limit).await).map_err(|error| error.to_string())
    }

    #[tokio::test]
    async fn only_a_gate_that_ran_to_its_end_gives_a_verdict() {
        let long = Duration::from_secs(60);
        assert_eq!(shell("exit 0", long).await, Ok(None));
        for code in [1, 2, 101, 128, 255] {
            assert_eq!(shell(&format!("echo broken; exit {code}"), long).await, Ok(Some("broken".to_owned())), "{code}");
        }
        for (script, reason) in [
            ("exit 126", "126"),
            ("exit 127", "127"),
            ("exit 137", "137"),
            ("kill -9 $$", "killed"),
            ("echo 'No space left on device (os error 28)' >&2; exit 1", "disk is full"),
            ("echo 'Disk quota exceeded'; exit 1", "disk is full"),
        ] {
            assert!(shell(script, long).await.is_err_and(|error| error.contains(reason)), "{script}");
        }
    }

    #[tokio::test]
    async fn gate_that_runs_out_of_time_gives_no_verdict() {
        let result = shell("echo still busy; exec sleep 60", Duration::from_millis(300)).await;
        assert!(result.is_err_and(|error| error.contains("timed out")));
    }
}
