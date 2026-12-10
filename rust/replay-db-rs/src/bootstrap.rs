use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::process::Command;

use crate::error::ReplayDbError;

pub(crate) const HOST: &str = "127.0.0.1";
pub(crate) const DB_USER: &str = "factory";
pub(crate) const DB_NAME: &str = "postgres";
pub(crate) const INITDB: &str = "initdb";
pub(crate) const PG_CTL: &str = "pg_ctl";
pub(crate) const TOOL_TIMEOUT: Duration = Duration::from_secs(180);
pub(crate) const PG_STOP_TIMEOUT_SECS: &str = "30";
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

pub(crate) async fn run_initdb(initdb: &Path, data_dir: &Path) -> Result<(), ReplayDbError> {
    let mut command = Command::new(initdb);
    command
        .arg("-D")
        .arg(data_dir)
        .arg("--auth=trust")
        .arg("--username")
        .arg(DB_USER)
        .arg("--no-locale");
    run_tool(INITDB, command).await
}

pub(crate) async fn run_pg_ctl_start(
    pg_ctl: &Path,
    data_dir: &Path,
    log_path: &Path,
    socket_dir: &Path,
    port: u16,
) -> Result<(), ReplayDbError> {
    let mut command = Command::new(pg_ctl);
    command
        .arg("-D")
        .arg(data_dir)
        .arg("-l")
        .arg(log_path)
        .arg("-o")
        .arg(format!("-h {HOST} -p {port} -k {}", socket_dir.display()))
        .arg("start");
    run_tool(PG_CTL, command).await
}

pub(crate) async fn run_pg_ctl_stop(pg_ctl: &Path, data_dir: &Path) -> Result<(), ReplayDbError> {
    let mut command = Command::new(pg_ctl);
    command
        .arg("-D")
        .arg(data_dir)
        .arg("-w")
        .arg("-t")
        .arg(PG_STOP_TIMEOUT_SECS)
        .arg("-m")
        .arg("fast")
        .arg("stop");
    run_tool(PG_CTL, command).await
}

pub(crate) async fn wait_for_ready(port: u16, log_path: &Path) -> Result<(), ReplayDbError> {
    let address = format!("{HOST}:{port}");
    let mut attempts: u32 = 0;
    loop {
        let probe = tokio::time::timeout(TCP_PROBE_TIMEOUT, TcpStream::connect(&address)).await;
        if matches!(probe, Ok(Ok(_))) {
            return Ok(());
        }
        attempts += 1;
        if attempts >= READINESS_ATTEMPTS {
            return Err(ReplayDbError::ReadinessTimeout {
                host: HOST,
                port,
                attempts,
                log: log_tail(log_path),
            });
        }
        tokio::time::sleep(READINESS_INTERVAL).await;
    }
}

async fn run_tool(tool: &'static str, mut command: Command) -> Result<(), ReplayDbError> {
    command.kill_on_drop(true);
    let output = tokio::time::timeout(TOOL_TIMEOUT, command.output())
        .await
        .map_err(|_| ReplayDbError::ToolTimeout { tool })?
        .map_err(|error| ReplayDbError::Spawn {
            tool,
            message: error.to_string(),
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
    match fs::read(path) {
        Ok(bytes) => {
            let start = bytes.len().saturating_sub(LOG_TAIL_BYTES);
            String::from_utf8_lossy(&bytes[start..]).into_owned()
        }
        Err(_) => String::new(),
    }
}
