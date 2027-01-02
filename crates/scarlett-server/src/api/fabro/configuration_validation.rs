use std::str::FromStr;

use serde::Serialize;

use super::*;

pub fn validate_mcp_replacement(
    replacement: &McpServerReplace,
    host_processes: &dyn HostProcessPolicy,
) -> Result<(), ConfigurationError> {
    if replacement.display_name.trim().is_empty() {
        return Err(ConfigurationError::Validation(
            "mcp server display name must not be empty".to_owned(),
        ));
    }
    for (field, value) in [
        ("startup_timeout_secs", replacement.startup_timeout_secs),
        ("tool_timeout_secs", replacement.tool_timeout_secs),
    ] {
        i64::try_from(value).map_err(|_| {
            ConfigurationError::Validation(format!(
                "mcp server {field} value {value} exceeds the signed 64-bit range"
            ))
        })?;
    }
    match &replacement.transport {
        McpTransport::Stdio { command, .. } => {
            if !host_processes.enabled() {
                return Err(ConfigurationError::Validation("stdio MCP servers run in the run's worker on the server host, outside the sandbox, and host processes are disabled; set `[server.sandbox.host_processes] enabled = true` in the server's settings.toml to allow them, or use a `sandbox` or `http` server".to_owned()));
            }
            validate_command(command)?;
        }
        McpTransport::Sandbox { command, .. } => validate_command(command)?,
        McpTransport::Http { url, .. } if url.trim().is_empty() => {
            return Err(ConfigurationError::Validation(
                "mcp server transport is invalid: url must not be empty".to_owned(),
            ));
        }
        McpTransport::Http { .. } => {}
    }
    reject_nul_mcp(replacement)
}

fn validate_command(command: &[String]) -> Result<(), ConfigurationError> {
    if command
        .first()
        .is_none_or(|program| program.trim().is_empty())
    {
        Err(ConfigurationError::Validation(
            "mcp server transport is invalid: command program must not be empty".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn reject_nul(field: &str, value: &str) -> Result<(), ConfigurationError> {
    if value.contains('\0') {
        Err(ConfigurationError::Validation(format!(
            "{field} contains a NUL character"
        )))
    } else {
        Ok(())
    }
}

fn reject_nul_mcp(replacement: &McpServerReplace) -> Result<(), ConfigurationError> {
    reject_nul("display_name", &replacement.display_name)?;
    if let Some(description) = &replacement.description {
        reject_nul("description", description)?;
    }
    match &replacement.transport {
        McpTransport::Stdio { command, env } | McpTransport::Sandbox { command, env, .. } => {
            for value in command {
                reject_nul("command", value)?;
            }
            for (key, value) in env {
                reject_nul("env", key)?;
                reject_nul("env", value)?;
            }
        }
        McpTransport::Http { url, headers, .. } => {
            reject_nul("url", url)?;
            for (key, value) in headers {
                reject_nul("headers", key)?;
                reject_nul("headers", value)?;
            }
        }
    }
    Ok(())
}

pub fn validate_environment(settings: &EnvironmentSettings) -> Result<(), ConfigurationError> {
    if settings.provider.trim().is_empty() {
        return Err(ConfigurationError::Validation(
            "environment provider must not be empty".to_owned(),
        ));
    }
    if let Some(cwd) = settings.cwd.as_deref() {
        reject_nul("cwd", cwd)?;
        if !std::path::Path::new(cwd).is_absolute() {
            return Err(ConfigurationError::Validation(format!(
                "environment.cwd must be an absolute path: {cwd:?}"
            )));
        }
    }
    if settings.provider == "local" && settings.network.mode != NetworkMode::AllowAll {
        return Err(ConfigurationError::Validation(format!(
            "environment.network.mode {} is invalid: local environments cannot enforce blocked or CIDR allow-list networking",
            settings.network.mode.as_str()
        )));
    }
    if let Some(dockerfile) = &settings.image.dockerfile {
        dockerfile.inline_value()?;
    }
    for (field, value) in [
        ("provider", Some(settings.provider.as_str())),
        ("image.docker", settings.image.docker.as_deref()),
    ] {
        if let Some(value) = value {
            reject_nul(field, value)?;
        }
    }
    if let Some(dockerfile) = &settings.image.dockerfile {
        reject_nul("image.dockerfile", dockerfile.inline_value()?)?;
    }
    for value in &settings.network.allow {
        reject_nul("network.allow", value)?;
    }
    for (key, value) in &settings.labels {
        reject_nul("labels", key)?;
        reject_nul("labels", value)?;
    }
    for (key, value) in &settings.env {
        reject_nul("env", key)?;
        reject_nul("env", value)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct PersistedMcpServer<'a> {
    display_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    transport: &'a McpTransport,
    startup_timeout_secs: u64,
    tool_timeout_secs: u64,
}

fn mcp_canonical_bytes(replacement: &McpServerReplace) -> Result<Vec<u8>, ConfigurationError> {
    toml::to_string_pretty(&PersistedMcpServer {
        display_name: &replacement.display_name,
        description: replacement.description.as_deref(),
        transport: &replacement.transport,
        startup_timeout_secs: replacement.startup_timeout_secs,
        tool_timeout_secs: replacement.tool_timeout_secs,
    })
    .map(String::into_bytes)
    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))
}

fn mcp_revision(
    replacement: &McpServerReplace,
) -> Result<ConfigurationRevision, ConfigurationError> {
    Ok(ConfigurationRevision::from_bytes(&mcp_canonical_bytes(
        replacement,
    )?))
}

#[derive(Serialize, Default)]
struct EnvironmentLayer<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<ImageLayer<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resources: Option<ResourcesLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<NetworkLayer<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lifecycle: Option<LifecycleLayer>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<&'a str, &'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
struct ImageLayer<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    docker: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dockerfile: Option<&'a str>,
}

#[derive(Serialize)]
struct ResourcesLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk: Option<String>,
}

#[derive(Serialize)]
struct NetworkLayer<'a> {
    mode: &'a str,
    #[serde(skip_serializing_if = "slice_is_empty")]
    allow: &'a [String],
}

fn slice_is_empty<T>(values: &[T]) -> bool {
    values.is_empty()
}

#[derive(Serialize)]
struct LifecycleLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    preserve: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_on_terminal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_stop: Option<String>,
}

fn environment_layer(
    settings: &EnvironmentSettings,
) -> Result<EnvironmentLayer<'_>, ConfigurationError> {
    let image = if settings.image.docker.is_none() && settings.image.dockerfile.is_none() {
        None
    } else {
        Some(ImageLayer {
            docker: settings.image.docker.as_deref(),
            dockerfile: settings
                .image
                .dockerfile
                .as_ref()
                .map(DockerfileSource::inline_value)
                .transpose()?,
        })
    };
    let resources = if settings.resources.cpu.is_none()
        && settings.resources.memory.is_none()
        && settings.resources.disk.is_none()
    {
        None
    } else {
        Some(ResourcesLayer {
            cpu: settings.resources.cpu,
            memory: settings.resources.memory.as_ref().map(ToString::to_string),
            disk: settings.resources.disk.as_ref().map(ToString::to_string),
        })
    };
    let network =
        if settings.network.mode == NetworkMode::AllowAll && settings.network.allow.is_empty() {
            None
        } else {
            Some(NetworkLayer {
                mode: settings.network.mode.as_str(),
                allow: &settings.network.allow,
            })
        };
    let lifecycle = if !settings.lifecycle.preserve
        && settings.lifecycle.stop_on_terminal
        && settings.lifecycle.auto_stop.is_none()
    {
        None
    } else {
        Some(LifecycleLayer {
            preserve: settings.lifecycle.preserve.then_some(true),
            stop_on_terminal: (!settings.lifecycle.stop_on_terminal).then_some(false),
            auto_stop: settings
                .lifecycle
                .auto_stop
                .map(|duration| duration.to_string()),
        })
    };
    Ok(EnvironmentLayer {
        provider: Some(&settings.provider),
        cwd: settings.cwd.as_deref(),
        image,
        resources,
        network,
        lifecycle,
        labels: settings
            .labels
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect(),
        env: settings
            .env
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect(),
    })
}

fn environment_canonical_bytes(
    settings: &EnvironmentSettings,
) -> Result<Vec<u8>, ConfigurationError> {
    toml::to_string(&environment_layer(settings)?)
        .map(String::into_bytes)
        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))
}

fn environment_revision(
    settings: &EnvironmentSettings,
) -> Result<ConfigurationRevision, ConfigurationError> {
    Ok(ConfigurationRevision::from_bytes(
        &environment_canonical_bytes(settings)?,
    ))
}
