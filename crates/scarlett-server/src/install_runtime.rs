use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use scarlett_runtime::api_vault::{VaultError, VaultScope, VaultStore};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::units::fabro::fb02;

static FINISHED: AtomicBool = AtomicBool::new(true);
static COMPLETED_INSTALL: AtomicBool = AtomicBool::new(false);
static RESTART_PENDING: AtomicBool = AtomicBool::new(false);
static RESTART: AtomicBool = AtomicBool::new(false);
static RESTART_NOTIFY: Notify = Notify::const_new();

#[derive(Debug, thiserror::Error)]
pub(crate) enum InstallRuntimeError {
    #[error("install runtime database failed")]
    Database(#[from] sqlx::Error),
    #[error("install runtime vault failed")]
    Vault(#[from] VaultError),
    #[error("install runtime state is invalid")]
    InvalidState,
}

pub(crate) fn has_completed_install() -> bool {
    COMPLETED_INSTALL.load(Ordering::Acquire)
}

pub(crate) fn mode() -> &'static str {
    if FINISHED.load(Ordering::Acquire) {
        "normal"
    } else {
        "install"
    }
}

pub(crate) fn request_restart() {
    if RESTART_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        RESTART.store(true, Ordering::Release);
        RESTART_NOTIFY.notify_waiters();
    });
}

pub(crate) async fn restart_requested() {
    let notified = RESTART_NOTIFY.notified();
    tokio::pin!(notified);
    let _ = notified.as_mut().enable();
    if RESTART.load(Ordering::Acquire) {
        return;
    }
    notified.await;
}

pub(crate) fn restart_is_requested() -> bool {
    RESTART.load(Ordering::Acquire)
}

pub(crate) async fn load(
    pool: &PgPool,
    raw_key: &str,
) -> Result<HashMap<String, String>, InstallRuntimeError> {
    let row = sqlx::query_as::<_, (Value, bool)>(
        "SELECT state, finished_at IS NOT NULL FROM public.scarlett_install_session
         WHERE org_id = 'local' AND project_id = 'local' AND id = 'default'",
    )
    .fetch_optional(pool)
    .await?;
    let Some((state, finished)) = row else {
        FINISHED.store(false, Ordering::Release);
        COMPLETED_INSTALL.store(false, Ordering::Release);
        return Ok(HashMap::new());
    };
    FINISHED.store(finished, Ordering::Release);
    COMPLETED_INSTALL.store(finished, Ordering::Release);
    if !finished {
        return Ok(HashMap::new());
    }
    let vault = VaultStore::from_config_key(pool.clone(), raw_key)?;
    let scope = VaultScope::new("local", "local")?;
    let mut values = HashMap::new();
    for &(name, stored) in fb02::runtime_secret_names() {
        if let Some(value) = vault.secret_value(&scope, stored).await? {
            values.insert(name.to_owned(), value);
        }
    }
    copy_state(
        &mut values,
        &state,
        "/server/canonical_url",
        "SCARLETT_PUBLIC_URL",
    )?;
    if state
        .pointer("/object_store/provider")
        .and_then(Value::as_str)
        == Some("local")
    {
        copy_state(
            &mut values,
            &state,
            "/object_store/root",
            "SCARLETT_ARTIFACT_STORE",
        )?;
    }
    for (pointer, name) in [
        ("/github/app_id", "GITHUB_APP_ID"),
        ("/github/client_id", "GITHUB_APP_CLIENT_ID"),
        ("/github/slug", "GITHUB_APP_SLUG"),
    ] {
        if let Some(value) = state.pointer(pointer).and_then(Value::as_str) {
            values.insert(name.to_owned(), value.to_owned());
        } else if let Some(value) = state.pointer(pointer) {
            values.insert(name.to_owned(), value.to_string());
        }
    }
    crate::launch_environment::set_overlay(values.clone());
    Ok(values)
}

fn copy_state(
    values: &mut HashMap<String, String>,
    state: &Value,
    pointer: &str,
    name: &str,
) -> Result<(), InstallRuntimeError> {
    let value = state
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(InstallRuntimeError::InvalidState)?;
    values.insert(name.to_owned(), value.to_owned());
    Ok(())
}

pub(crate) fn managed_names() -> Vec<&'static str> {
    let mut names = fb02::runtime_secret_names()
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>();
    names.extend([
        "SCARLETT_PUBLIC_URL",
        "SCARLETT_ARTIFACT_STORE",
        "GITHUB_APP_ID",
        "GITHUB_APP_CLIENT_ID",
        "GITHUB_APP_SLUG",
    ]);
    names
}

#[cfg(unix)]
pub(crate) fn re_exec(values: &HashMap<String, String>) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;

    let mut command = std::process::Command::new(std::env::current_exe()?);
    configure_re_exec(&mut command, values);
    Err(command.exec())
}

#[cfg(not(unix))]
pub(crate) fn re_exec(values: &HashMap<String, String>) -> std::io::Result<()> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    configure_re_exec(&mut command, values);
    command.spawn()?;
    Ok(())
}

fn configure_re_exec(command: &mut std::process::Command, values: &HashMap<String, String>) {
    for name in managed_names() {
        command.env_remove(name);
    }
    command
        .args(std::env::args_os().skip(1))
        .envs(values)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
}
