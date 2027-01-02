use std::collections::BTreeMap;
use std::str::FromStr;

use async_trait::async_trait;
use sandbox_driver::{LifecycleTimers, NetworkPolicy, Resources, SandboxSource, SandboxSpec};
use scarlett_runtime::api_runs::run_settings::{self, RunSettingsError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::configuration::{Duration, PgConfigurationStore, Size};
use crate::units::contract::ProjectScope;

const BYTES_PER_MEGABYTE: u64 = 1_000_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RemoteProvider {
    Docker,
    Daytona,
}

impl RemoteProvider {
    pub(crate) const ALL: [Self; 2] = [Self::Docker, Self::Daytona];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Daytona => "daytona",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "docker" => Some(Self::Docker),
            "daytona" => Some(Self::Daytona),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ResolvedSandboxEnvironment {
    pub provider: RemoteProvider,
    pub spec: SandboxSpec,
}

#[derive(Clone, Debug)]
pub(crate) enum ResolvedRunEnvironment {
    Local {
        allow_local: bool,
    },
    Remote {
        environment: ResolvedSandboxEnvironment,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EnvironmentResolutionError {
    NotFound,
    Invalid,
    Unavailable,
}

#[async_trait]
pub(crate) trait RunEnvironmentResolver: Send + Sync {
    async fn resolve_run_environment(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
    ) -> Result<ResolvedRunEnvironment, EnvironmentResolutionError>;
}

pub(crate) fn from_pinned(
    row: &Value,
    pinned_allow_local: bool,
    host_local_enabled: bool,
) -> Result<ResolvedRunEnvironment, EnvironmentResolutionError> {
    let object = row.as_object().ok_or(EnvironmentResolutionError::Invalid)?;
    let provider = required_str(object, "provider")?;
    if provider == "local" {
        return Ok(ResolvedRunEnvironment::Local {
            allow_local: pinned_allow_local && host_local_enabled,
        });
    }
    let provider = RemoteProvider::parse(provider).ok_or(EnvironmentResolutionError::Invalid)?;
    let spec = sandbox_spec(object, provider)?;
    spec.validate()
        .map_err(|_| EnvironmentResolutionError::Invalid)?;
    Ok(ResolvedRunEnvironment::Remote {
        environment: ResolvedSandboxEnvironment { provider, spec },
    })
}

fn sandbox_spec(
    object: &Map<String, Value>,
    provider: RemoteProvider,
) -> Result<SandboxSpec, EnvironmentResolutionError> {
    let mut spec = SandboxSpec::new(sandbox_source(object)?)
        .resources(sandbox_resources(object)?)
        .network(sandbox_network(object, provider)?)
        .timers(sandbox_timers(object)?)
        .ephemeral(!required_bool(object, "lifecycle_preserve")?);
    if let Some(cwd) = optional_str(object, "cwd")? {
        spec = spec.working_directory(cwd);
    }
    for (key, value) in required_map(object, "labels_json")? {
        spec = spec.label(key, value);
    }
    for (key, value) in required_map(object, "env_json")? {
        spec = spec.env_var(key, value);
    }
    Ok(spec)
}

fn sandbox_source(
    object: &Map<String, Value>,
) -> Result<SandboxSource, EnvironmentResolutionError> {
    if let Some(reference) = optional_str(object, "image_docker")? {
        return Ok(SandboxSource::Image {
            reference: reference.to_owned(),
        });
    }
    let content = optional_str(object, "image_dockerfile_inline")?
        .ok_or(EnvironmentResolutionError::Invalid)?;
    Ok(SandboxSource::Dockerfile {
        content: content.to_owned(),
    })
}

fn sandbox_resources(object: &Map<String, Value>) -> Result<Resources, EnvironmentResolutionError> {
    let mut resources = Resources::default();
    resources.cpu_cores = optional_cpu(object)?;
    resources.memory_mb = optional_size_mb(object, "resources_memory")?;
    resources.disk_mb = optional_size_mb(object, "resources_disk")?;
    resources.gpus = None;
    Ok(resources)
}

fn optional_cpu(object: &Map<String, Value>) -> Result<Option<u32>, EnvironmentResolutionError> {
    let Some(value) = object.get("resources_cpu") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let cores = value.as_i64().ok_or(EnvironmentResolutionError::Invalid)?;
    let cores = u32::try_from(cores).map_err(|_| EnvironmentResolutionError::Invalid)?;
    if cores == 0 {
        return Err(EnvironmentResolutionError::Invalid);
    }
    Ok(Some(cores))
}

fn optional_size_mb(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, EnvironmentResolutionError> {
    let Some(value) = optional_str(object, field)? else {
        return Ok(None);
    };
    let size = Size::from_str(value).map_err(|_| EnvironmentResolutionError::Invalid)?;
    Ok(Some(size.as_bytes().div_ceil(BYTES_PER_MEGABYTE)))
}

fn sandbox_network(
    object: &Map<String, Value>,
    provider: RemoteProvider,
) -> Result<NetworkPolicy, EnvironmentResolutionError> {
    match required_str(object, "network_mode")? {
        "allow_all" => Ok(NetworkPolicy::AllowAll),
        "block" => Ok(NetworkPolicy::Block),
        "cidr_allow_list" => {
            if provider == RemoteProvider::Docker {
                return Err(EnvironmentResolutionError::Invalid);
            }
            let cidrs = required_list(object, "network_allow_json")?;
            if cidrs.is_empty() {
                return Err(EnvironmentResolutionError::Invalid);
            }
            Ok(NetworkPolicy::CidrAllowList { cidrs })
        }
        _ => Err(EnvironmentResolutionError::Invalid),
    }
}

fn sandbox_timers(
    object: &Map<String, Value>,
) -> Result<LifecycleTimers, EnvironmentResolutionError> {
    let mut timers = LifecycleTimers::default();
    if let Some(value) = optional_str(object, "lifecycle_auto_stop")? {
        let duration =
            Duration::from_str(value).map_err(|_| EnvironmentResolutionError::Invalid)?;
        timers.auto_stop_after_idle = Some(std::time::Duration::from_millis(duration.as_millis()));
    }
    Ok(timers)
}

fn required_str<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, EnvironmentResolutionError> {
    optional_str(object, field)?.ok_or(EnvironmentResolutionError::Invalid)
}

fn optional_str<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<Option<&'a str>, EnvironmentResolutionError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(EnvironmentResolutionError::Invalid),
    }
}

fn required_bool(
    object: &Map<String, Value>,
    field: &str,
) -> Result<bool, EnvironmentResolutionError> {
    object
        .get(field)
        .and_then(Value::as_bool)
        .ok_or(EnvironmentResolutionError::Invalid)
}

fn required_list(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Vec<String>, EnvironmentResolutionError> {
    let entries = object
        .get(field)
        .and_then(Value::as_array)
        .ok_or(EnvironmentResolutionError::Invalid)?;
    entries
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .map(str::to_owned)
                .ok_or(EnvironmentResolutionError::Invalid)
        })
        .collect()
}

fn required_map(
    object: &Map<String, Value>,
    field: &str,
) -> Result<BTreeMap<String, String>, EnvironmentResolutionError> {
    let entries = object
        .get(field)
        .and_then(Value::as_object)
        .ok_or(EnvironmentResolutionError::Invalid)?;
    entries
        .iter()
        .map(|(key, value)| {
            let value = value.as_str().ok_or(EnvironmentResolutionError::Invalid)?;
            Ok((key.clone(), value.to_owned()))
        })
        .collect()
}

fn resolution_failure(error: RunSettingsError) -> EnvironmentResolutionError {
    match error {
        RunSettingsError::NotFound | RunSettingsError::MissingEnvironment { .. } => {
            EnvironmentResolutionError::NotFound
        }
        RunSettingsError::Database(_) => EnvironmentResolutionError::Unavailable,
        RunSettingsError::Malformed
        | RunSettingsError::MissingMcpServer { .. }
        | RunSettingsError::DryRunNotAllowed => EnvironmentResolutionError::Invalid,
    }
}

#[async_trait]
impl RunEnvironmentResolver for PgConfigurationStore {
    async fn resolve_run_environment(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
    ) -> Result<ResolvedRunEnvironment, EnvironmentResolutionError> {
        let scope =
            scarlett_runtime::api_runs::Scope::new(scope.org_id(), scope.project_id().to_string())
                .map_err(|_| EnvironmentResolutionError::Invalid)?;
        let settings = run_settings::resolve_scoped(self.pool(), &scope, run_id)
            .await
            .map_err(resolution_failure)?;
        if !settings.referenced {
            return Err(EnvironmentResolutionError::NotFound);
        }
        let pinned = settings
            .allow_local()
            .map_err(|_| EnvironmentResolutionError::Invalid)?;
        from_pinned(&settings.environment, pinned, self.local_enabled())
    }
}

#[cfg(test)]
#[path = "run-environment-tests.rs"]
mod run_environment_tests;
