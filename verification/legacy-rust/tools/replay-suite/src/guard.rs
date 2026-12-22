use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardError {
    pub message: String,
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GuardError {}

fn guard_err(msg: impl Into<String>) -> GuardError {
    GuardError {
        message: msg.into(),
    }
}

pub fn expected_disposable_db_url(pg_port: u16, db_name: &str) -> String {
    format!("postgres://factory:factory@127.0.0.1:{pg_port}/{db_name}")
}

pub fn verify_disposable_db_env(
    disposable_flag: Option<&str>,
    database_url: Option<&str>,
    pg_port: u16,
    db_name: &str,
) -> Result<(), GuardError> {
    if disposable_flag != Some("yes") {
        return Err(guard_err(
            "SCARLETT_PARITY_DISPOSABLE_DB must be set to 'yes'",
        ));
    }
    let expected = expected_disposable_db_url(pg_port, db_name);
    let expected_no_pw = format!("postgres://factory@127.0.0.1:{pg_port}/{db_name}");
    match database_url {
        Some(url) if url == expected || url == expected_no_pw => Ok(()),
        Some(other) => Err(guard_err(format!(
            "DATABASE_URL mismatch: expected '{expected}', got '{other}'"
        ))),
        None => Err(guard_err(format!(
            "DATABASE_URL is not set; expected '{expected}'"
        ))),
    }
}

pub fn check_disposable_db_from_process_env(pg_port: u16, db_name: &str) -> Result<(), GuardError> {
    let flag = env::var("SCARLETT_PARITY_DISPOSABLE_DB").ok();
    let url = env::var("DATABASE_URL").ok();
    verify_disposable_db_env(flag.as_deref(), url.as_deref(), pg_port, db_name)
}

pub fn parse_proc_net_dev_interfaces(content: &str) -> Vec<String> {
    let mut interfaces = Vec::new();
    for line in content.lines() {
        if line.contains('|') {
            continue;
        }
        if let Some((iface, _rest)) = line.split_once(':') {
            let trimmed = iface.trim();
            if !trimmed.is_empty() {
                interfaces.push(trimmed.to_owned());
            }
        }
    }
    interfaces
}

pub fn verify_loopback_only_interfaces(content: &str) -> Result<(), GuardError> {
    let interfaces = parse_proc_net_dev_interfaces(content);
    for iface in interfaces {
        if iface != "lo" {
            return Err(guard_err(format!(
                "non-loopback network interface detected: '{iface}'; run in a loopback-only namespace"
            )));
        }
    }
    Ok(())
}

pub fn check_loopback_only() -> Result<(), GuardError> {
    let content = fs::read_to_string("/proc/net/dev")
        .map_err(|e| guard_err(format!("failed to read /proc/net/dev: {e}")))?;
    verify_loopback_only_interfaces(&content)
}

pub fn check_lab_no_runtime_env_files(lab_dir: &Path) -> Result<(), GuardError> {
    let entries = fs::read_dir(lab_dir)
        .map_err(|e| guard_err(format!("failed to read lab dir {}: {e}", lab_dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| guard_err(format!("failed to read lab entry: {e}")))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(".env") && name_str != ".env.example" {
            return Err(guard_err(format!(
                "original lab contains runtime env file '{}'",
                name_str
            )));
        }
    }
    Ok(())
}

pub fn check_port_available(port: u16) -> Result<(), GuardError> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    TcpListener::bind(addr)
        .map(|_| ())
        .map_err(|e| guard_err(format!("loopback port {port} is unavailable: {e}")))
}

pub fn build_clean_env(
    home_dir: &Path,
    pg_port: u16,
    db_name: &str,
    http_port: Option<u16>,
    overrides: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(path) = env::var("PATH") {
        map.insert("PATH".to_owned(), path);
    }
    map.insert("HOME".to_owned(), home_dir.to_string_lossy().into_owned());
    map.insert("USER".to_owned(), "factory".to_owned());
    map.insert("LOGNAME".to_owned(), "factory".to_owned());
    map.insert("LANG".to_owned(), "C.UTF-8".to_owned());
    map.insert("TZ".to_owned(), "UTC".to_owned());
    map.insert("HOST".to_owned(), "127.0.0.1".to_owned());
    if let Some(p) = http_port {
        map.insert("PORT".to_owned(), p.to_string());
    }
    map.insert(
        "DATABASE_URL".to_owned(),
        expected_disposable_db_url(pg_port, db_name),
    );
    map.insert("PGHOST".to_owned(), "127.0.0.1".to_owned());
    map.insert("PGPORT".to_owned(), pg_port.to_string());
    map.insert("PGUSER".to_owned(), "factory".to_owned());
    map.insert("SCARLETT_PARITY_DISPOSABLE_DB".to_owned(), "yes".to_owned());
    map.insert("SCARLETT_TELEMETRY_DISABLED".to_owned(), "1".to_owned());
    map.insert("SCARLETT_OFFLINE".to_owned(), "1".to_owned());
    for (k, v) in overrides {
        map.insert(k.clone(), v.clone());
    }
    map
}
