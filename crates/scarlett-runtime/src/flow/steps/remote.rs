use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use scarlett_flow::limits::MAX_PAYLOAD_BYTES;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::results;
use super::sandbox::text;

pub const MAX_ENVIRONMENT_VARIABLES: usize = 256;
pub const MAX_ENVIRONMENT_BYTES: usize = 64 * 1024;
pub const MAX_ENVIRONMENT_NAME_BYTES: usize = 255;
pub const PROCESS_DEADLINE: Duration = Duration::from_secs(900);

pub struct RemoteCommand {
    pub run_id: Uuid,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub environment: BTreeMap<String, String>,
    pub deadline: Duration,
    pub output_limit: usize,
    pub cancel: CancellationToken,
    pub kill: CancellationToken,
}

pub struct RemoteOutcome {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteFailure {
    LocalSelected,
    LocalForbidden,
    Retry,
    Permanent(&'static str),
    RunEnded,
    Cancelled,
    Killed,
    TimedOut,
    OutputLimit,
}

impl RemoteFailure {
    pub fn class(self) -> &'static str {
        match self {
            Self::LocalSelected => "local_selected",
            Self::LocalForbidden => "local_execution_forbidden",
            Self::Retry => "sandbox_unavailable",
            Self::Permanent(_) => "sandbox_permanent",
            Self::RunEnded => "run_ended",
            Self::Cancelled => "cancelled",
            Self::Killed => "killed",
            Self::TimedOut => "timeout",
            Self::OutputLimit => "output_limit",
        }
    }
}

pub trait RemoteLauncher: Send + Sync {
    fn launch<'a>(
        &'a self,
        command: RemoteCommand,
    ) -> Pin<Box<dyn Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>>;
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if name.len() > MAX_ENVIRONMENT_NAME_BYTES
        || !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return false;
    }
    !matches!(
        name,
        "PATH"
            | "HOME"
            | "TMPDIR"
            | "IFS"
            | "ENV"
            | "BASH_ENV"
            | "SHELLOPTS"
            | "BASHOPTS"
            | "RUSTDOC"
    ) && !name.starts_with("LD_")
        && !name.starts_with("CARGO")
        && !name.starts_with("RUSTC")
        && !name.starts_with("RUSTUP_")
}

pub fn environment(config: &Value) -> Result<BTreeMap<String, String>, &'static str> {
    let mut environment = BTreeMap::new();
    let Some(value) = config.get("env") else {
        return Ok(environment);
    };
    let entries = value.as_object().ok_or("process_environment")?;
    if entries.len() > MAX_ENVIRONMENT_VARIABLES {
        return Err("process_environment");
    }
    let mut bytes = 0usize;
    for (name, value) in entries {
        if !valid_name(name) {
            return Err("process_environment");
        }
        let value = text(value).map_err(|_| "process_environment")?;
        bytes = bytes
            .checked_add(name.len() + value.len() + 2)
            .ok_or("process_environment")?;
        if bytes > MAX_ENVIRONMENT_BYTES {
            return Err("process_environment");
        }
        environment.insert(name.clone(), value.to_owned());
    }
    Ok(environment)
}

fn invocation(config: &Value) -> Result<(String, Vec<String>), &'static str> {
    let program = text(config.get("command").ok_or("process_config")?)?;
    if program.trim().is_empty() || !results::safe(config) {
        return Err("process_config");
    }
    let args = config.get("args");
    let mut argv = Vec::new();
    let executable = if let Some(shell) = config.get("shell") {
        let shell = text(shell)?;
        if shell.is_empty() || shell.starts_with('-') || shell.contains('=') {
            return Err("process_config");
        }
        argv.extend(["-c".to_owned(), program.to_owned(), shell.to_owned()]);
        shell.to_owned()
    } else if args.is_some() {
        if program.starts_with('-') || program.contains('=') {
            return Err("process_config");
        }
        program.to_owned()
    } else {
        argv.extend(["-c".to_owned(), program.to_owned()]);
        "/usr/bin/sh".to_owned()
    };
    if let Some(args) = args {
        for arg in args.as_array().ok_or("process_config")? {
            argv.push(text(arg)?.to_owned());
        }
    }
    Ok((executable, argv))
}

fn cwd(config: &Value) -> Result<Option<String>, &'static str> {
    let Some(value) = config.get("cwd") else {
        return Ok(Some(".".to_owned()));
    };
    let cwd = text(value)?;
    let path = std::path::Path::new(cwd);
    if path.is_absolute()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err("process_config");
    }
    Ok(Some(cwd.to_owned()))
}

pub fn command(run_id: Uuid, config: &Value) -> Result<RemoteCommand, &'static str> {
    let (program, args) = invocation(config)?;
    Ok(RemoteCommand {
        run_id,
        program,
        args,
        cwd: cwd(config)?,
        environment: environment(config)?,
        deadline: PROCESS_DEADLINE,
        output_limit: MAX_PAYLOAD_BYTES,
        cancel: CancellationToken::new(),
        kill: CancellationToken::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_and_argument_invocations_match_local_semantics() {
        let (program, args) = invocation(&json!({"command": "echo hi"})).unwrap();
        assert_eq!(program, "/usr/bin/sh");
        assert_eq!(args, ["-c", "echo hi"]);
        let (program, args) =
            invocation(&json!({"command": "/bin/echo", "args": ["a b", "$(false)"]})).unwrap();
        assert_eq!(program, "/bin/echo");
        assert_eq!(args, ["a b", "$(false)"]);
        let (program, args) = invocation(&json!({
            "command": "echo hi",
            "shell": "/bin/bash",
            "args": ["extra"]
        }))
        .unwrap();
        assert_eq!(program, "/bin/bash");
        assert_eq!(args, ["-c", "echo hi", "/bin/bash", "extra"]);
    }

    #[test]
    fn rejects_invalid_invocations_and_working_directories() {
        for config in [
            json!({"command": "  "}),
            json!({"command": "echo", "args": "wrong"}),
            json!({"command": "echo", "args": ["a\0b"]}),
            json!({"command": "-echo", "args": []}),
            json!({"command": "echo", "shell": "-bash"}),
            json!({"command": "echo", "cwd": "/etc"}),
            json!({"command": "echo", "cwd": "../outside"}),
        ] {
            assert!(command(Uuid::nil(), &config).is_err(), "{config}");
        }
    }

    #[test]
    fn environment_is_structured_and_validated() {
        let command = command(
            Uuid::nil(),
            &json!({"command": "echo", "env": {"MY_VAR": "a b", "_OTHER": "x"}}),
        )
        .unwrap();
        assert_eq!(
            command.environment.get("MY_VAR").map(String::as_str),
            Some("a b")
        );
        assert!(!command.args.iter().any(|arg| arg.contains("MY_VAR")));
        for config in [
            json!({"command": "echo", "env": ["A=B"]}),
            json!({"command": "echo", "env": {"A=B": "C"}}),
            json!({"command": "echo", "env": {"1A": "C"}}),
            json!({"command": "echo", "env": {"A": false}}),
            json!({"command": "echo", "env": {"PATH": "/tmp"}}),
            json!({"command": "echo", "env": {"LD_PRELOAD": "x"}}),
            json!({"command": "echo", "env": {"BASH_ENV": "x"}}),
            json!({"command": "echo", "env": {"CARGO_HOME": "x"}}),
            json!({"command": "echo", "env": {"A": "x\0y"}}),
        ] {
            assert!(environment(&config).is_err(), "{config}");
        }
    }

    #[test]
    fn environment_limits_are_enforced() {
        let too_many = serde_json::Map::from_iter(
            (0..=MAX_ENVIRONMENT_VARIABLES).map(|index| (format!("V{index}"), json!("x"))),
        );
        assert!(environment(&json!({"env": too_many})).is_err());
        assert!(environment(&json!({"env": {"A": "x".repeat(MAX_ENVIRONMENT_BYTES)}})).is_err());
        let long_name = "A".repeat(MAX_ENVIRONMENT_NAME_BYTES + 1);
        let mut entries = serde_json::Map::new();
        entries.insert(long_name, json!("x"));
        assert!(environment(&json!({"env": entries})).is_err());
        let accepted = command(
            Uuid::nil(),
            &json!({"command": "echo", "env": {"A": "x".repeat(1024)}}),
        )
        .unwrap();
        assert_eq!(accepted.environment.len(), 1);
    }

    #[test]
    fn failure_classes_never_mean_local_fallback() {
        for failure in [
            RemoteFailure::LocalForbidden,
            RemoteFailure::Retry,
            RemoteFailure::Permanent("no"),
            RemoteFailure::RunEnded,
            RemoteFailure::TimedOut,
            RemoteFailure::OutputLimit,
        ] {
            assert_ne!(failure.class(), "local_selected");
        }
        assert_eq!(
            RemoteFailure::LocalForbidden.class(),
            "local_execution_forbidden"
        );
    }
}
