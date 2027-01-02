use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use scarlett_runtime::api_vault::{VaultError, VaultScope, VaultStore};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::units::run_api::installation;

static INSTALL_ALLOWED: AtomicBool = AtomicBool::new(true);
static FINISHED: AtomicBool = AtomicBool::new(true);
static COMPLETED_INSTALL: AtomicBool = AtomicBool::new(false);
static RESTART_PENDING: AtomicBool = AtomicBool::new(false);
static RESTART: AtomicBool = AtomicBool::new(false);
static RESTART_NOTIFY: Notify = Notify::const_new();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ModeDecision {
    install_allowed: bool,
    finished: bool,
    completed_install: bool,
}

fn mode_decision(session_finished: Option<bool>, existing: bool) -> ModeDecision {
    match session_finished {
        Some(finished) => ModeDecision {
            install_allowed: !finished,
            finished,
            completed_install: finished,
        },
        None => ModeDecision {
            install_allowed: !existing,
            finished: existing,
            completed_install: false,
        },
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum InstallRuntimeError {
    #[error("install runtime database failed")]
    Database(#[from] sqlx::Error),
    #[error("install runtime vault failed")]
    Vault(#[from] VaultError),
    #[error("install runtime state is invalid")]
    InvalidState,
    #[error("install runtime store failed")]
    Store(#[from] installation::store::StoreError),
}

fn apply_mode(decision: ModeDecision) {
    INSTALL_ALLOWED.store(decision.install_allowed, Ordering::Release);
    FINISHED.store(decision.finished, Ordering::Release);
    COMPLETED_INSTALL.store(decision.completed_install, Ordering::Release);
}

pub(crate) fn has_completed_install() -> bool {
    COMPLETED_INSTALL.load(Ordering::Acquire)
}

pub(crate) fn install_allowed() -> bool {
    INSTALL_ALLOWED.load(Ordering::Acquire)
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
    scarlett_runtime::background::spawn(async {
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
        let existing = installation::store::existing_deployment(pool).await? || configured_credentials();
        apply_mode(mode_decision(None, existing));
        return Ok(HashMap::new());
    };
    apply_mode(mode_decision(Some(finished), false));
    if !finished {
        return Ok(HashMap::new());
    }
    let vault = VaultStore::from_config_key(pool.clone(), raw_key)?;
    let scope = VaultScope::new("local", "local")?;
    let mut values = HashMap::new();
    for &(name, stored) in installation::runtime_secret_names() {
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
    export_object_store_environment(&mut values, &state)?;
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
    let values = operator_precedence(values, crate::launch_environment::operator_var);
    crate::launch_environment::set_overlay(values.clone());
    Ok(values)
}

fn export_object_store_environment(
    values: &mut HashMap<String, String>,
    state: &Value,
) -> Result<(), InstallRuntimeError> {
    match state
        .pointer("/object_store/provider")
        .and_then(Value::as_str)
    {
        Some("local") => copy_state(
            values,
            state,
            "/object_store/root",
            "SCARLETT_ARTIFACT_STORE",
        ),
        Some("s3") => {
            let root = object_store_metadata_root(state);
            values.insert("SCARLETT_ARTIFACT_STORE".to_owned(), root);
            copy_state(
                values,
                state,
                "/object_store/bucket",
                "SCARLETT_ARTIFACT_S3_BUCKET",
            )?;
            copy_state(
                values,
                state,
                "/object_store/region",
                "SCARLETT_ARTIFACT_S3_REGION",
            )?;
            if let Some(endpoint) = state
                .pointer("/object_store/endpoint")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
            {
                values.insert(
                    "SCARLETT_ARTIFACT_S3_ENDPOINT".to_owned(),
                    endpoint.to_owned(),
                );
            }
            Ok(())
        }
        _ => Err(InstallRuntimeError::InvalidState),
    }
}

fn object_store_metadata_root(state: &Value) -> String {
    state
        .pointer("/object_store/root")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            crate::catalog_environment::app_data_dir()
                .map(|dir| dir.join("artifacts"))
                .unwrap_or_else(|| std::path::PathBuf::from("artifacts"))
                .display()
                .to_string()
        })
}

fn operator_precedence(
    values: HashMap<String, String>,
    lookup: impl Fn(&str) -> Option<String>,
) -> HashMap<String, String> {
    values
        .into_iter()
        .filter(|(name, _)| lookup(name).is_none_or(|current| current.trim().is_empty()))
        .collect()
}

pub(crate) fn pending_environment(installed: &HashMap<String, String>) -> HashMap<String, String> {
    pending_environment_with(installed, crate::launch_environment::operator_var)
}

fn pending_environment_with(
    installed: &HashMap<String, String>,
    lookup: impl Fn(&str) -> Option<String>,
) -> HashMap<String, String> {
    installed
        .iter()
        .filter(|(name, value)| {
            !value.is_empty() && lookup(name).is_none_or(|current| current.trim().is_empty())
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

fn configured_credentials() -> bool {
    configured_credentials_with(crate::launch_environment::var)
}

fn configured_credentials_with(lookup: impl Fn(&str) -> Option<String>) -> bool {
    installation::runtime_secret_names().iter().any(|(name, stored)| {
        [name, stored]
            .into_iter()
            .filter_map(|key| lookup(key))
            .any(|value| !value.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_operator_or_install_credential_counts_as_existing() {
        assert!(!configured_credentials_with(|_| None));
        assert!(configured_credentials_with(|name| {
            (name == "GITHUB_ACCESS_TOKEN").then(|| "configured".to_owned())
        }));
        assert!(configured_credentials_with(|name| {
            (name == "SCARLETT_DEV_TOKEN").then(|| "configured".to_owned())
        }));
        assert!(!configured_credentials_with(|name| {
            (name == "OPENAI_API_KEY").then(String::new)
        }));
    }

    #[test]
    fn operator_configuration_wins_over_installed_values() {
        let installed = HashMap::from([
            (
                "SCARLETT_ARTIFACT_STORE".to_owned(),
                "/installer/artifacts".to_owned(),
            ),
            (
                "GITHUB_ACCESS_TOKEN".to_owned(),
                "installed-token".to_owned(),
            ),
        ]);
        let effective = operator_precedence(installed.clone(), |name| {
            (name == "SCARLETT_ARTIFACT_STORE").then(|| "/operator/artifacts".to_owned())
        });
        assert!(!effective.contains_key("SCARLETT_ARTIFACT_STORE"));
        assert_eq!(
            effective.get("GITHUB_ACCESS_TOKEN").map(String::as_str),
            Some("installed-token")
        );
    }

    #[test]
    fn re_exec_only_adds_values_the_operator_did_not_configure() {
        let installed = HashMap::from([
            (
                "SCARLETT_ARTIFACT_STORE".to_owned(),
                "/installer/artifacts".to_owned(),
            ),
            (
                "GITHUB_ACCESS_TOKEN".to_owned(),
                "installed-token".to_owned(),
            ),
            ("EMPTY_VALUE".to_owned(), String::new()),
        ]);
        let pending = pending_environment_with(&installed, |name| {
            (name == "SCARLETT_ARTIFACT_STORE").then(|| "/operator/artifacts".to_owned())
        });
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending.get("GITHUB_ACCESS_TOKEN").map(String::as_str),
            Some("installed-token")
        );
        let settled = pending_environment_with(&installed, |name| installed.get(name).cloned());
        assert!(settled.is_empty());
    }

    #[test]
    fn fresh_database_without_session_row_allows_install() {
        let decision = mode_decision(None, false);
        assert!(decision.install_allowed);
        assert!(!decision.finished);
        assert!(!decision.completed_install);
    }

    #[test]
    fn existing_deployment_without_session_row_never_enters_install() {
        let decision = mode_decision(None, true);
        assert!(!decision.install_allowed);
        assert!(decision.finished);
        assert!(!decision.completed_install);
    }

    #[test]
    fn unfinished_session_row_allows_install() {
        let decision = mode_decision(Some(false), false);
        assert!(decision.install_allowed);
        assert!(!decision.finished);
        assert!(!decision.completed_install);
    }

    #[test]
    fn s3_state_exports_bucket_settings_without_secrets() {
        let state = serde_json::json!({
            "object_store": {
                "provider": "s3",
                "bucket": "run-api-artifacts",
                "region": "us-east-1",
                "credential_mode": "access_key",
            }
        });
        let mut values = HashMap::new();
        export_object_store_environment(&mut values, &state).expect("export");
        assert_eq!(
            values
                .get("SCARLETT_ARTIFACT_S3_BUCKET")
                .map(String::as_str),
            Some("run-api-artifacts")
        );
        assert_eq!(
            values
                .get("SCARLETT_ARTIFACT_S3_REGION")
                .map(String::as_str),
            Some("us-east-1")
        );
        assert!(values.contains_key("SCARLETT_ARTIFACT_STORE"));
        assert!(!values.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert!(!values.contains_key("AWS_ACCESS_KEY_ID"));
    }

    #[test]
    fn s3_endpoint_export_covers_custom_buckets() {
        let state = serde_json::json!({
            "object_store": {
                "provider": "s3",
                "bucket": "b",
                "region": "r",
                "endpoint": "http://127.0.0.1:9000",
            }
        });
        let mut values = HashMap::new();
        export_object_store_environment(&mut values, &state).expect("export");
        assert_eq!(
            values
                .get("SCARLETT_ARTIFACT_S3_ENDPOINT")
                .map(String::as_str),
            Some("http://127.0.0.1:9000")
        );
        let absent = serde_json::json!({
            "object_store": {"provider": "s3", "bucket": "b", "region": "r"}
        });
        let mut empty = HashMap::new();
        export_object_store_environment(&mut empty, &absent).expect("export");
        assert!(!empty.contains_key("SCARLETT_ARTIFACT_S3_ENDPOINT"));
    }

    #[test]
    fn missing_object_store_provider_is_rejected() {
        let mut values = HashMap::new();
        assert!(matches!(
            export_object_store_environment(&mut values, &serde_json::json!({})),
            Err(InstallRuntimeError::InvalidState)
        ));
    }

    #[test]
    fn finished_session_row_closes_install() {
        let decision = mode_decision(Some(true), false);
        assert!(!decision.install_allowed);
        assert!(decision.finished);
        assert!(decision.completed_install);
    }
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
    command
        .args(std::env::args_os().skip(1))
        .envs(values)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
}
