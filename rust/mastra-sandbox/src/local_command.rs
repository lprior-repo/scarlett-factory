//! Local host command runner: the `executeCommand` of `@mastra/core` `LocalSandbox`.
//!
//! A command runs as `/bin/sh -c <command> <quoted args>` in its own process group, with the
//! environment replaced (not extended) by `PATH` from the host, the sandbox environment, then
//! the per-call environment. Stdin is closed. A timeout sends TERM to the group, then KILL after
//! a grace period, and reports exit 124 with a timeout line on stderr. A signal exit reports 128.
//! Output keeps only the newest bytes, up to a retention cap.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mastra_workspace::path;

use crate::local_sandbox::LocalSandboxSpec;

/// Newest bytes kept per output stream (`maxRetainedBytes` default of the original).
pub const MAX_RETAINED_BYTES: usize = 1_048_576;
/// Exit code of a command that hit its timeout.
pub const TIMEOUT_EXIT_CODE: i32 = 124;
/// Grace between TERM and KILL on timeout, and between process exit and reading its output.
pub const GRACE_MS: u64 = 2_000;

/// The result of one command: its retained output and its exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// Per-call options. `None` fields take the sandbox's value.
#[derive(Debug, Default, Clone, Copy)]
pub struct CommandOptions<'a> {
    pub cwd: Option<&'a str>,
    pub env: Option<&'a BTreeMap<String, String>>,
    pub timeout_ms: Option<u64>,
}

/// Quote one argument as the original's `shellQuote`: bare when it is only safe characters,
/// otherwise single-quoted with embedded quotes escaped.
pub fn shell_quote(arg: &str) -> String {
    let bare = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '=' | ':' | '@')
        });
    if bare {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// The shell line for `command` with `args` appended and quoted.
pub fn full_command(command: &str, args: &[&str]) -> String {
    if args.is_empty() {
        command.to_owned()
    } else {
        let quoted: Vec<String> = args.iter().map(|arg| shell_quote(arg)).collect();
        format!("{command} {}", quoted.join(" "))
    }
}

/// The working directory a command runs in: an absolute `cwd` as given, a relative one joined
/// onto the sandbox's working directory, and the working directory when none is given.
pub fn resolve_cwd(working_directory: &str, cwd: Option<&str>) -> String {
    match cwd {
        None => working_directory.to_owned(),
        Some(cwd) if cwd.starts_with('/') => cwd.to_owned(),
        Some(cwd) => path::join(&[working_directory, cwd]),
    }
}

/// The child's environment: `PATH` from the host, then the sandbox's, then the call's.
pub fn build_env(
    host_path: Option<&str>,
    sandbox_env: &BTreeMap<String, String>,
    call_env: Option<&BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(path) = host_path {
        env.insert("PATH".to_owned(), path.to_owned());
    }
    env.extend(sandbox_env.iter().map(|(k, v)| (k.clone(), v.clone())));
    if let Some(call_env) = call_env {
        env.extend(call_env.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    env
}

/// Run `command` with `args` in `spec`'s sandbox.
pub fn execute(
    host_path: Option<&str>,
    spec: &LocalSandboxSpec,
    command: &str,
    args: &[&str],
    options: CommandOptions<'_>,
) -> io::Result<CommandResult> {
    let timeout_ms = options.timeout_ms.unwrap_or(spec.timeout_ms);
    let cwd = resolve_cwd(&spec.working_directory, options.cwd);
    let env = build_env(host_path, &spec.env, options.env);
    let script = full_command(command, args);

    let mut process = Command::new("/bin/sh");
    process
        .arg("-c")
        .arg(&script)
        .current_dir(&cwd)
        .env_clear()
        .envs(&env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process.process_group(0);
    let mut child = process.spawn()?;

    let stdout = Retained::default();
    let stderr = Retained::default();
    let out_done = stdout.drain(child.stdout.take());
    let err_done = stderr.drain(child.stderr.take());

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let mut kill_at = None;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let now = Instant::now();
        if !timed_out && now >= deadline {
            timed_out = true;
            signal_group(&mut child, "-TERM");
            kill_at = Some(now + Duration::from_millis(GRACE_MS));
        }
        if kill_at.is_some_and(|at| now >= at) {
            signal_group(&mut child, "-KILL");
            kill_at = None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    if timed_out {
        signal_group(&mut child, "-KILL");
    }

    let grace_end = Instant::now() + Duration::from_millis(GRACE_MS);
    for done in [out_done, err_done].into_iter().flatten() {
        let _ = done.recv_timeout(grace_end.saturating_duration_since(Instant::now()));
    }

    let mut stderr_text = stderr.text();
    let exit_code = if timed_out {
        stderr_text.push_str(&format!("\nProcess timed out after {timeout_ms}ms"));
        TIMEOUT_EXIT_CODE
    } else {
        exit_code_of(status)
    };
    Ok(CommandResult {
        stdout: stdout.text(),
        stderr: stderr_text,
        exit_code,
    })
}

/// The original's `toExitCode`: a signal exit with no code is 128, otherwise the code.
fn exit_code_of(status: ExitStatus) -> i32 {
    status.code().unwrap_or(128)
}

fn signal_group(child: &mut Child, signal: &str) {
    let _ = Command::new("kill")
        .args([signal, "--", &format!("-{}", child.id())])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The newest bytes of one stream, filled by a reader thread.
#[derive(Debug, Default, Clone)]
struct Retained(Arc<Mutex<Vec<u8>>>);

impl Retained {
    /// Read `pipe` to its end on a thread. The returned receiver disconnects when the reader ends.
    fn drain<R: Read + Send + 'static>(
        &self,
        pipe: Option<R>,
    ) -> Option<std::sync::mpsc::Receiver<()>> {
        let mut pipe = pipe?;
        let sink = self.0.clone();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        thread::spawn(move || {
            let _tx = tx;
            let mut chunk = [0_u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut buf) = sink.lock() {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.len() > 2 * MAX_RETAINED_BYTES {
                                let cut = buf.len() - MAX_RETAINED_BYTES;
                                buf.drain(..cut);
                            }
                        }
                    }
                }
            }
        });
        Some(rx)
    }

    fn text(&self) -> String {
        let bytes = self.0.lock().map(|buf| buf.clone()).unwrap_or_default();
        let start = bytes.len().saturating_sub(MAX_RETAINED_BYTES);
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(dir: &str, timeout_ms: u64) -> LocalSandboxSpec {
        LocalSandboxSpec {
            id: "t".to_owned(),
            working_directory: dir.to_owned(),
            timeout_ms,
            env: BTreeMap::from([("SANDBOX".to_owned(), "yes".to_owned())]),
        }
    }

    #[test]
    fn quotes_only_unsafe_arguments() {
        assert_eq!(shell_quote("plain-arg_1.x"), "plain-arg_1.x");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn env_is_replaced_with_host_path_then_sandbox_then_call() {
        let sandbox = BTreeMap::from([("K".to_owned(), "sandbox".to_owned())]);
        let call = BTreeMap::from([("K".to_owned(), "call".to_owned())]);
        let env = build_env(Some("/usr/bin"), &sandbox, Some(&call));
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(env.get("K").map(String::as_str), Some("call"));
        assert_eq!(build_env(None, &sandbox, None).get("PATH"), None);
    }

    #[test]
    fn runs_in_working_directory_with_replaced_env() -> io::Result<()> {
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().into_owned();
        let result = execute(
            Some("/usr/bin:/bin"),
            &spec(&dir, 10_000),
            "printf '%s|%s' \"$SANDBOX\" \"$PWD\"",
            &[],
            CommandOptions::default(),
        )?;
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.starts_with("yes|"), "{}", result.stdout);
        Ok(())
    }

    #[test]
    fn reports_nonzero_exit_and_stderr() -> io::Result<()> {
        let result = execute(
            None,
            &spec("/", 10_000),
            "echo err >&2; exit 7",
            &[],
            CommandOptions::default(),
        )?;
        assert_eq!(result.exit_code, 7);
        assert_eq!(result.stderr, "err\n");
        Ok(())
    }

    #[test]
    fn timeout_reports_124_and_timeout_line() -> io::Result<()> {
        let result = execute(
            None,
            &spec("/", 100),
            "sleep 30",
            &[],
            CommandOptions::default(),
        )?;
        assert_eq!(result.exit_code, TIMEOUT_EXIT_CODE);
        assert!(
            result.stderr.ends_with("\nProcess timed out after 100ms"),
            "{}",
            result.stderr
        );
        Ok(())
    }
}
