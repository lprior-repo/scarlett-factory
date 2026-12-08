//! Local host command runner: the `executeCommand` of `@mastra/core` `LocalSandbox`.
//!
//! A command runs as `/bin/sh -c <command> <quoted args>` in its own process group, with the
//! environment replaced (not extended) by `PATH` from the host, the sandbox environment, then
//! the per-call environment. Stdin is closed. A timeout sends TERM to the group, then KILL after
//! a grace period, and reports exit 124 with a timeout line on stderr. A signal exit reports 128.
//! Output is decoded as UTF-8 (a BOM at stream start is dropped, invalid bytes become U+FFFD) and
//! keeps only the newest decoded bytes, cut on a character boundary, up to a retention cap.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use mastra_workspace::path;

use crate::local_sandbox::LocalSandboxSpec;

/// Newest decoded bytes kept per output stream (`maxRetainedBytes` default of the original).
pub const MAX_RETAINED_BYTES: usize = 1_048_576;
/// Exit code of a command that hit its timeout.
pub const TIMEOUT_EXIT_CODE: i32 = 124;
/// Exit code of a command killed by a signal without an exit code.
pub const SIGNAL_EXIT_CODE: i32 = 128;
/// Grace between TERM and KILL on timeout, and between process exit and reading its output.
pub const GRACE_MS: u64 = 2_000;

const REPLACEMENT: &str = "\u{FFFD}";
const BOM: char = '\u{FEFF}';

/// The result of one command, with the fields of the original's `CommandResult`.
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
    let started = Instant::now();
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

    let stdout = Arc::new(Mutex::new(Stream::default()));
    let stderr = Arc::new(Mutex::new(Stream::default()));
    let out_done = drain(Arc::clone(&stdout), child.stdout.take());
    let err_done = drain(Arc::clone(&stderr), child.stderr.take());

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

    let killed = status.signal().is_some();
    let exit_code = if timed_out {
        TIMEOUT_EXIT_CODE
    } else {
        exit_code_of(status)
    };
    let out = locked(&stdout).captured();
    let err = {
        let mut stream = locked(&stderr);
        if timed_out {
            stream.push(&format!("\nProcess timed out after {timeout_ms}ms"));
        }
        stream.captured()
    };
    let execution_time_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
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
        command: script,
    })
}

/// The original's `toExitCode`: a signal exit with no code is 128, otherwise the code.
fn exit_code_of(status: ExitStatus) -> i32 {
    status.code().unwrap_or(SIGNAL_EXIT_CODE)
}

fn signal_group(child: &mut Child, signal: &str) {
    let _ = Command::new("kill")
        .args([signal, "--", &format!("-{}", child.id())])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn locked(stream: &Mutex<Stream>) -> MutexGuard<'_, Stream> {
    stream.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Read `pipe` to its end on a thread, feeding `stream`. The returned receiver disconnects once
/// the stream has been finished.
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

/// A retained output stream: the decoded text, the decoded byte total, and bytes of an
/// incomplete UTF-8 sequence waiting for the next chunk.
#[derive(Debug, Default)]
struct Stream {
    text: String,
    total: usize,
    pending: Vec<u8>,
    started: bool,
}

/// The retained text of one stream and what was dropped before it.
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

    /// Append decoded text. A byte order mark is dropped only at the start of the stream.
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

    /// Append text to the stream. The buffer is trimmed lazily to keep at least the cap.
    fn push(&mut self, text: &str) {
        self.total += text.len();
        self.text.push_str(text);
        if self.text.len() > 2 * MAX_RETAINED_BYTES {
            let cut = floor_boundary(&self.text, self.text.len() - MAX_RETAINED_BYTES);
            self.text.drain(..cut);
        }
    }

    /// The newest character-aligned suffix of at most the cap, and what was dropped before it.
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

/// The largest character boundary at or before `index`.
fn floor_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// The smallest character boundary at or after `index`.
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

    /// Decode `bytes` the way a reader does: 8 KiB chunks, then end of stream.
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
        // 2 + 400000 * 3 decoded bytes: the newest 1048575 bytes are 349525 euro signs.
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
}
