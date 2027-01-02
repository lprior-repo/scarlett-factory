use std::ffi::OsString;
use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use crate::error::ReplayDbError;
use crate::tools::ValidatedToolPaths;
use tokio::net::TcpStream;

pub(crate) const HOST: &str = "127.0.0.1";
pub(crate) const DB_USER: &str = "factory";
pub(crate) const DB_NAME: &str = "postgres";
pub(crate) const TOOL_TIMEOUT: Duration = Duration::from_secs(180);
pub(crate) const PG_STOP_TIMEOUT_SECS: &str = "120";
pub(crate) const READINESS_ATTEMPTS: u32 = 400;
pub(crate) const READINESS_INTERVAL: Duration = Duration::from_millis(50);
pub(crate) const TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(300);
pub(crate) const LOG_TAIL_BYTES: usize = 4096;

pub(crate) fn allocate_port() -> Result<u16, ReplayDbError> {
    let listener = TcpListener::bind((HOST, 0))?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

pub(crate) async fn run_initdb(
    tools: &ValidatedToolPaths,
    data_dir: &Path,
) -> Result<(), ReplayDbError> {
    let mut command = tokio::process::Command::new("initdb");
    command
        .env("PATH", tools.initdb_path())
        .arg("-D")
        .arg(data_dir)
        .arg("--auth=trust")
        .arg("--username")
        .arg(DB_USER)
        .arg("--no-locale")
        .arg("--encoding=UTF8")
        .arg("--no-sync");
    check_output("initdb", command.kill_on_drop(true).output()).await
}

pub(crate) async fn run_pg_ctl_start(
    tools: &ValidatedToolPaths,
    data_dir: &Path,
    log_path: &Path,
    socket_dir: &Path,
    port: u16,
) -> Result<(), ReplayDbError> {
    let mut command = tokio::process::Command::new("pg_ctl");
    command
        .env("PATH", tools.pg_ctl_path())
        .arg("-D")
        .arg(data_dir)
        .arg("-l")
        .arg(log_path)
        .arg("-o")
        .arg(format!(
            "-h {HOST} -p {port} -k {} -c fsync=off",
            socket_dir.display()
        ))
        .arg("start");
    check_output("pg_ctl", command.kill_on_drop(true).output())
        .await
        .map_err(|mut error| {
            if let ReplayDbError::ToolFailed { stderr, .. } = &mut error {
                stderr.push_str(&log_tail(log_path));
            }
            error
        })
}

pub(crate) async fn run_pg_ctl_stop(
    tools: &ValidatedToolPaths,
    data_dir: &Path,
) -> Result<(), ReplayDbError> {
    let mut command = pg_ctl_stop_command(tools.pg_ctl_path(), data_dir);
    check_output("pg_ctl", command.kill_on_drop(true).output()).await
}

pub(crate) fn pg_ctl_stop_command(path: &OsString, data_dir: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("pg_ctl");
    command.env("PATH", path).arg("-D").arg(data_dir).args([
        "-w",
        "-t",
        PG_STOP_TIMEOUT_SECS,
        "-m",
        "fast",
        "stop",
    ]);
    command
}

pub(crate) async fn wait_for_ready(port: u16, log_path: &Path) -> Result<(), ReplayDbError> {
    let address = format!("{HOST}:{port}");
    for attempts in 1..=READINESS_ATTEMPTS {
        let probe = tokio::time::timeout(TCP_PROBE_TIMEOUT, TcpStream::connect(&address)).await;
        if matches!(probe, Ok(Ok(_))) {
            return Ok(());
        }
        if attempts == READINESS_ATTEMPTS {
            return Err(ReplayDbError::ReadinessTimeout {
                host: HOST,
                port,
                attempts,
                log: log_tail(log_path),
            });
        }
        tokio::time::sleep(READINESS_INTERVAL).await;
    }
    Err(ReplayDbError::ReadinessTimeout {
        host: HOST,
        port,
        attempts: READINESS_ATTEMPTS,
        log: log_tail(log_path),
    })
}

async fn check_output(
    tool: &'static str,
    output: impl Future<Output = std::io::Result<std::process::Output>>,
) -> Result<(), ReplayDbError> {
    let output = tokio::time::timeout(TOOL_TIMEOUT, output)
        .await
        .map_err(|_| ReplayDbError::ToolTimeout { tool })?
        .map_err(|error| ReplayDbError::Spawn {
            tool,
            message: error.to_string(),
            error: Box::new(error),
        })?;
    if output.status.success() {
        return Ok(());
    }
    Err(ReplayDbError::ToolFailed {
        tool,
        code: output.status.code(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn log_tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let Ok(len) = file.seek(SeekFrom::End(0)) else {
        return String::new();
    };
    let limit = match u64::try_from(LOG_TAIL_BYTES) {
        Ok(limit) => limit,
        Err(_) => u64::MAX,
    };
    let mut bytes = Vec::new();
    if file
        .seek(SeekFrom::Start(len.saturating_sub(limit)))
        .is_err()
        || file.take(limit).read_to_end(&mut bytes).is_err()
    {
        return String::new();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
