use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::workspace::path;

use crate::workspace_sandbox::local_sandbox::LocalSandboxSpec;

pub const MAX_RETAINED_BYTES: usize = 1_048_576;
pub const TIMEOUT_EXIT_CODE: i32 = 124;
pub const SIGNAL_EXIT_CODE: i32 = 128;
pub const GRACE_MS: u64 = 2_000;

const REPLACEMENT: &str = "\u{FFFD}";
const BOM: char = '\u{FEFF}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub success: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub execution_time_ms: u64,
    pub killed: bool,
    pub timed_out: bool,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub stdout_dropped_bytes: usize,
    pub stderr_dropped_bytes: usize,
    pub command: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CommandOptions<'a> {
    pub cwd: Option<&'a str>,
    pub env: Option<&'a BTreeMap<String, String>>,
    pub timeout_ms: Option<u64>,
}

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

pub fn full_command(command: &str, args: &[&str]) -> String {
    if args.is_empty() {
        command.to_owned()
    } else {
        let quoted: Vec<String> = args.iter().map(|arg| shell_quote(arg)).collect();
        format!("{command} {}", quoted.join(" "))
    }
}

pub fn resolve_cwd(working_directory: &str, cwd: Option<&str>) -> String {
    match cwd {
        None => working_directory.to_owned(),
        Some(cwd) if cwd.starts_with('/') => cwd.to_owned(),
        Some(cwd) => path::join(&[working_directory, cwd]),
    }
}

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

pub fn execute(
    host_path: Option<&str>,
    spec: &LocalSandboxSpec,
    command: &str,
    args: &[&str],
    options: CommandOptions<'_>,
) -> io::Result<CommandResult> {
    spawn(host_path, spec, command, args, options)?.wait()
}

/// A command that has been spawned but not yet waited on.
///
/// Dropping it kills the child and its whole process group and reaps the
/// child, even while the stdout/stderr drain threads still hold the captured
/// streams: the pipes close on kill, the drain threads see EOF and finish on
/// their own. Drop never waits for the drain to finish.
pub struct RunningCommand {
    child: Child,
    stdout: Arc<Mutex<Stream>>,
    stderr: Arc<Mutex<Stream>>,
    out_done: Option<Receiver<()>>,
    err_done: Option<Receiver<()>>,
    script: String,
    timeout_ms: u64,
    started: Instant,
    finished: bool,
}

impl Drop for RunningCommand {
    fn drop(&mut self) {
        if !self.finished {
            signal_group(&self.child, rustix::process::Signal::KILL);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl RunningCommand {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn wait(mut self) -> io::Result<CommandResult> {
        let timeout_ms = self.timeout_ms;
        let timeout = Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let mut kill_at = None;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(err) => {
                    // A polling failure must not leak the process group:
                    // kill the group and reap before propagating the error.
                    signal_group(&self.child, rustix::process::Signal::KILL);
                    let _ = self.child.wait();
                    self.finished = true;
                    return Err(err);
                }
            }
            let now = Instant::now();
            if !timed_out && now.duration_since(self.started) >= timeout {
                timed_out = true;
                signal_group(&self.child, rustix::process::Signal::TERM);
                kill_at = Some(now + Duration::from_millis(GRACE_MS));
            }
            if kill_at.is_some_and(|at| now >= at) {
                signal_group(&self.child, rustix::process::Signal::KILL);
                kill_at = None;
            }
            thread::sleep(Duration::from_millis(5));
        };
        if timed_out {
            signal_group(&self.child, rustix::process::Signal::KILL);
        }

        let grace_end = Instant::now() + Duration::from_millis(GRACE_MS);
        for done in [self.out_done.take(), self.err_done.take()]
            .into_iter()
            .flatten()
        {
            let _ = done.recv_timeout(grace_end.saturating_duration_since(Instant::now()));
        }

        let killed = status.signal().is_some();
        let exit_code = if timed_out {
            TIMEOUT_EXIT_CODE
        } else {
            exit_code_of(status)
        };
        let out = locked(&self.stdout).captured();
        let err = {
            let mut stream = locked(&self.stderr);
            if timed_out {
                stream.push(&format!("\nProcess timed out after {timeout_ms}ms"));
            }
            stream.captured()
        };
        let execution_time_ms =
            u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.finished = true;
        Ok(CommandResult {
            success: exit_code == 0,
            exit_code,
            stdout: out.text,
            stderr: err.text,
            execution_time_ms,
            killed,
            timed_out,
            stdout_truncated: out.truncated,
            stderr_truncated: err.truncated,
            stdout_dropped_bytes: out.dropped_bytes,
            stderr_dropped_bytes: err.dropped_bytes,
            command: std::mem::take(&mut self.script),
        })
    }
}

pub fn spawn(
    host_path: Option<&str>,
    spec: &LocalSandboxSpec,
    command: &str,
    args: &[&str],
    options: CommandOptions<'_>,
) -> io::Result<RunningCommand> {
    let started = Instant::now();
    let timeout_ms = options.timeout_ms.unwrap_or(spec.timeout_ms);
    let cwd = resolve_cwd(&spec.working_directory, options.cwd);
    let env = build_env(host_path, &spec.env, options.env);
    let script = full_command(command, args);

    #[expect(
        clippy::disallowed_methods,
        reason = "the local workspace sandbox runs agent commands here"
    )]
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

    let stdout = Arc::new(Mutex::new(Stream::default()));
    let stderr = Arc::new(Mutex::new(Stream::default()));
    let out_done = drain(Arc::clone(&stdout), child.stdout.take());
    let err_done = drain(Arc::clone(&stderr), child.stderr.take());

    Ok(RunningCommand {
        child,
        stdout,
        stderr,
        out_done,
        err_done,
        script,
        timeout_ms,
        started,
        finished: false,
    })
}

fn exit_code_of(status: ExitStatus) -> i32 {
    status.code().unwrap_or(SIGNAL_EXIT_CODE)
}

fn signal_group(child: &Child, signal: rustix::process::Signal) {
    let _ = rustix::process::kill_process_group(rustix::process::Pid::from_child(child), signal);
}

fn locked(stream: &Mutex<Stream>) -> MutexGuard<'_, Stream> {
    stream.lock().unwrap_or_else(PoisonError::into_inner)
}

fn drain<R: Read + Send + 'static>(
    stream: Arc<Mutex<Stream>>,
    pipe: Option<R>,
) -> Option<Receiver<()>> {
    let mut pipe = pipe?;
    let (tx, rx) = mpsc::channel::<()>();
    thread::spawn(move || {
        let _tx = tx;
        let mut chunk = [0_u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => locked(&stream).feed(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        locked(&stream).finish();
    });
    Some(rx)
}

#[derive(Debug, Default)]
struct Stream {
    text: String,
    total: usize,
    pending: Vec<u8>,
    started: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Captured {
    text: String,
    truncated: bool,
    dropped_bytes: usize,
}

impl Stream {
    fn feed(&mut self, bytes: &[u8]) {
        let mut input = std::mem::take(&mut self.pending);
        input.extend_from_slice(bytes);
        self.decode(&input, false);
    }

    fn finish(&mut self) {
        let input = std::mem::take(&mut self.pending);
        self.decode(&input, true);
    }

    fn decode(&mut self, mut input: &[u8], end: bool) {
        loop {
            match std::str::from_utf8(input) {
                Ok(text) => {
                    self.push_decoded(text);
                    return;
                }
                Err(err) => {
                    let (good, rest) = input.split_at(err.valid_up_to());
                    self.push_decoded(std::str::from_utf8(good).unwrap_or_default());
                    match err.error_len() {
                        Some(len) => {
                            self.push_decoded(REPLACEMENT);
                            input = rest.get(len..).unwrap_or_default();
                        }
                        None => {
                            if end {
                                self.push_decoded(REPLACEMENT);
                            } else {
                                self.pending = rest.to_vec();
                            }
                            return;
                        }
                    }
                }
            }
        }
    }

    fn push_decoded(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.started {
            self.push(text);
        } else {
            self.started = true;
            self.push(text.strip_prefix(BOM).unwrap_or(text));
        }
    }

    fn push(&mut self, text: &str) {
        self.total += text.len();
        self.text.push_str(text);
        if self.text.len() > 2 * MAX_RETAINED_BYTES {
            let cut = floor_boundary(&self.text, self.text.len() - MAX_RETAINED_BYTES);
            self.text.drain(..cut);
        }
    }

    fn captured(&self) -> Captured {
        let start = if self.text.len() > MAX_RETAINED_BYTES {
            ceil_boundary(&self.text, self.text.len() - MAX_RETAINED_BYTES)
        } else {
            0
        };
        let text = self.text.get(start..).unwrap_or_default().to_owned();
        let dropped_bytes = self.total.saturating_sub(text.len());
        Captured {
            truncated: dropped_bytes > 0,
            dropped_bytes,
            text,
        }
    }
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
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

    fn captured(bytes: &[u8]) -> Captured {
        let mut stream = Stream::default();
        for chunk in bytes.chunks(8192) {
            stream.feed(chunk);
        }
        stream.finish();
        stream.captured()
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
    fn strips_only_a_leading_bom() {
        let got = captured(b"\xEF\xBB\xBFhi\xEF\xBB\xBF");
        assert_eq!(got.text, "hi\u{FEFF}");
        assert!(!got.truncated);
    }

    #[test]
    fn invalid_bytes_become_replacements_and_incomplete_tail_one_replacement() {
        let got = captured(b"\xFF\xFEabc\xE2\x82");
        assert_eq!(got.text, "\u{FFFD}\u{FFFD}abc\u{FFFD}");
    }

    #[test]
    fn multibyte_split_across_chunks_decodes_without_replacement() {
        let mut stream = Stream::default();
        for byte in "é€".as_bytes() {
            stream.feed(std::slice::from_ref(byte));
        }
        stream.finish();
        assert_eq!(stream.captured().text, "é€");
    }

    #[test]
    fn keeps_newest_cap_bytes_cut_on_character_boundary() {
        let mut bytes = b"xy".to_vec();
        bytes.extend("€".repeat(400_000).as_bytes());
        let got = captured(&bytes);
        assert_eq!(got.text.len(), 1_048_575);
        assert_eq!(got.text.chars().count(), 349_525);
        assert!(got.text.chars().all(|c| c == '€'));
        assert!(got.truncated);
        assert_eq!(got.dropped_bytes, 151_427);
    }

    #[test]
    fn keeps_newest_cap_bytes_of_two_byte_text() {
        let mut bytes = b"x".to_vec();
        bytes.extend("é".repeat(600_000).as_bytes());
        let got = captured(&bytes);
        assert_eq!(got.text.len(), 1_048_576);
        assert_eq!(got.text.chars().count(), 524_288);
        assert_eq!(got.dropped_bytes, 151_425);
    }

    #[test]
    fn cut_lands_inside_ascii_run_before_multibyte_tail() {
        let mut bytes = "a".repeat(1_048_570).into_bytes();
        bytes.extend("€€€".as_bytes());
        bytes.extend(b"bbbbb");
        let got = captured(&bytes);
        assert_eq!(got.text.len(), 1_048_576);
        assert!(got.text.starts_with("aaaaaa"));
        assert!(got.text.ends_with("€bbbbb"));
        assert_eq!(got.dropped_bytes, 8);
    }

    #[test]
    fn mixed_tail_keeps_whole_characters_only() {
        let mut bytes = "€".repeat(400_000).into_bytes();
        bytes.push(b'a');
        let got = captured(&bytes);
        assert_eq!(got.text.len(), 1_048_576);
        assert_eq!(got.text.chars().count(), 349_526);
        assert!(got.text.ends_with("€€€€€a"));
        assert_eq!(got.dropped_bytes, 151_425);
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
        assert!(result.success);
        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.starts_with("yes|"), "{}", result.stdout);
        Ok(())
    }

    #[test]
    fn selected_session_workspace_controls_command_location() -> io::Result<()> {
        use crate::workspace::local_sandbox::{LocalFactorySandbox, SandboxEnv};

        let root = tempfile::tempdir()?;
        let factory = LocalFactorySandbox::new(
            root.path().to_string_lossy(),
            SandboxEnv::PerSession(Box::new(|id| {
                BTreeMap::from([("SESSION".to_owned(), id.to_owned())])
            })),
        );
        for id in ["first", "second"] {
            let spec = factory.create(id);
            std::fs::create_dir_all(&spec.working_directory)?;
            let result = execute(
                None,
                &spec,
                "printf '%s' \"$SESSION\" > result.txt",
                &[],
                CommandOptions::default(),
            )?;
            assert!(result.success, "{}", result.stderr);
        }
        assert_eq!(
            std::fs::read_to_string(root.path().join("first/result.txt"))?,
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("second/result.txt"))?,
            "second"
        );
        assert!(!root.path().join("result.txt").exists());
        Ok(())
    }

    #[test]
    fn reports_nonzero_exit_stderr_and_command_line() -> io::Result<()> {
        let result = execute(
            None,
            &spec("/", 10_000),
            "echo err >&2; exit 7",
            &[],
            CommandOptions::default(),
        )?;
        assert!(!result.success);
        assert_eq!(result.exit_code, 7);
        assert_eq!(result.stderr, "err\n");
        assert_eq!(result.command, "echo err >&2; exit 7");
        assert!(!result.killed && !result.timed_out);
        Ok(())
    }

    #[test]
    fn timeout_reports_124_killed_and_timeout_line() -> io::Result<()> {
        let result = execute(
            None,
            &spec("/", 100),
            "sleep 30",
            &[],
            CommandOptions::default(),
        )?;
        assert_eq!(result.exit_code, TIMEOUT_EXIT_CODE);
        assert!(result.timed_out);
        assert!(result.killed);
        assert!(!result.success);
        assert!(
            result.stderr.ends_with("\nProcess timed out after 100ms"),
            "{}",
            result.stderr
        );
        Ok(())
    }

    #[test]
    fn term_ignoring_command_is_killed_after_grace_period() -> io::Result<()> {
        let result = execute(
            None,
            &spec("/", 100),
            "trap '' TERM; while :; do sleep 0.2; done",
            &[],
            CommandOptions::default(),
        )?;
        assert_eq!(result.exit_code, TIMEOUT_EXIT_CODE);
        assert!(result.timed_out);
        assert!(
            result.killed,
            "SIGKILL after {GRACE_MS}ms grace must terminate a TERM-ignoring group"
        );
        assert!(!result.success);
        Ok(())
    }

    #[test]
    fn signal_exit_reports_128_and_killed() -> io::Result<()> {
        let result = execute(
            None,
            &spec("/", 10_000),
            "kill -9 $$",
            &[],
            CommandOptions::default(),
        )?;
        assert_eq!(result.exit_code, SIGNAL_EXIT_CODE);
        assert!(result.killed);
        assert!(!result.timed_out);
        Ok(())
    }

    fn proc_running(pid: u32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        stat.rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_some_and(|state| !matches!(state, 'Z' | 'X'))
    }

    fn wait_until_stopped(pid: u32, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while proc_running(pid) {
            assert!(
                Instant::now() < deadline,
                "{what} (pid {pid}) must stop after cancellation"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn dropping_a_running_command_kills_child_and_group_while_stdout_is_held() {
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().into_owned();
        // A group member outlives the shell until the whole group is killed.
        let running = spawn(
            None,
            &spec(&dir, 60_000),
            "sleep 30 & echo $!; wait",
            &[],
            CommandOptions::default(),
        )
        .expect("spawn must succeed");
        let shell_pid = running.pid();

        // Hold stdout while the command runs, as a concurrent observer would.
        let held_stdout = Arc::clone(&running.stdout);
        let deadline = Instant::now() + Duration::from_secs(5);
        let stdout_text = loop {
            let text = locked(&held_stdout).text.clone();
            if text.contains('\n') {
                break text;
            }
            assert!(
                Instant::now() < deadline,
                "stdout drain must deliver the pid while the command runs: {text:?}"
            );
            thread::sleep(Duration::from_millis(5));
        };
        let group_member_pid: u32 = stdout_text
            .trim()
            .parse()
            .expect("stdout must contain the background pid");

        assert!(proc_running(shell_pid));
        assert!(proc_running(group_member_pid));

        // Dropping while stdout is still held must kill the child and the
        // whole process group and reap the child without waiting on the
        // drain threads.
        let stdout_lock = locked(&held_stdout);
        drop(running);
        drop(stdout_lock);
        drop(held_stdout);
        wait_until_stopped(shell_pid, "dropped command's shell");
        wait_until_stopped(group_member_pid, "dropped command's group member");
    }

    #[test]
    fn cancelling_one_command_preserves_the_other_sandbox_and_output() -> io::Result<()> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let run = |directory: &std::path::Path, script: &str| {
            spawn(
                Some("/usr/bin:/bin"),
                &spec(&directory.to_string_lossy(), 10_000),
                script,
                &[],
                CommandOptions::default(),
            )
        };
        let pending = run(first.path(), "exec sleep 30")?;
        let completed = run(second.path(), "pwd -P")?;
        let cancelled_pid = pending.pid();
        assert_ne!(cancelled_pid, completed.pid());
        drop(pending);
        wait_until_stopped(cancelled_pid, "cancelled command");
        let output = completed.wait()?;
        assert!(output.success);
        assert_eq!(std::path::Path::new(output.stdout.trim_end()), second.path().canonicalize()?);
        Ok(())
    }

    #[test]
    fn wait_preserves_normal_exit_after_spawn() -> io::Result<()> {
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().into_owned();
        let result = spawn(
            Some("/usr/bin:/bin"),
            &spec(&dir, 10_000),
            "printf ready",
            &[],
            CommandOptions::default(),
        )?
        .wait()?;
        assert!(result.success);
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout, "ready");
        assert!(!result.timed_out && !result.killed);
        Ok(())
    }

    #[test]
    fn wait_still_enforces_timeout() -> io::Result<()> {
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().into_owned();
        let result = spawn(
            None,
            &spec(&dir, 100),
            "sleep 30",
            &[],
            CommandOptions::default(),
        )?
        .wait()?;
        assert_eq!(result.exit_code, TIMEOUT_EXIT_CODE);
        assert!(result.timed_out && result.killed);
        assert!(result.stderr.ends_with("\nProcess timed out after 100ms"));
        Ok(())
    }
}
