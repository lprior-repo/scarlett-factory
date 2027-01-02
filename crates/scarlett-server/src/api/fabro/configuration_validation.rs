use std::collections::BTreeMap;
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
    let provider =
        normalize_provider(&settings.provider).map_err(ConfigurationError::Validation)?;
    if settings.allow_local && provider != "local" {
        return Err(environment_invalid(
            "environment.allow_local",
            "only local environments may run on the host",
        ));
    }
    if let Some(cwd) = settings.cwd.as_deref() {
        reject_nul("cwd", cwd)?;
        if cwd.trim().is_empty() {
            return Err(environment_invalid(
                "environment.cwd",
                "cwd must not be empty",
            ));
        }
        if !std::path::Path::new(cwd).is_absolute() {
            return Err(environment_invalid(
                "environment.cwd",
                "cwd must be an absolute path",
            ));
        }
    }
    for (index, cidr) in settings.network.allow.iter().enumerate() {
        reject_nul("network.allow", cidr)?;
        if cidr.parse::<ipnet::IpNet>().is_err() {
            return Err(environment_invalid(
                &format!("environment.network.allow[{index}]"),
                &format!("invalid CIDR: {cidr}"),
            ));
        }
    }
    if provider == "local"
        && matches!(
            settings.network.mode,
            NetworkMode::Block | NetworkMode::CidrAllowList
        )
    {
        return Err(environment_invalid(
            "environment.network.mode",
            "local environments cannot enforce blocked or CIDR allow-list networking",
        ));
    }
    if provider == "docker" && settings.network.mode == NetworkMode::CidrAllowList {
        return Err(environment_invalid(
            "environment.network.mode",
            "docker environments cannot enforce CIDR allow-list networking",
        ));
    }
    if provider == "daytona"
        && settings.image.docker.is_some()
        && settings.image.dockerfile.is_some()
    {
        return Err(environment_invalid(
            "environment.image",
            "daytona environments accept either image.docker or image.dockerfile, not both",
        ));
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

fn environment_invalid(path: &str, reason: &str) -> ConfigurationError {
    ConfigurationError::Validation(format!(
        "environment settings are invalid: {path}: invalid value - {reason}"
    ))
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

pub(super) fn mcp_revision(
    replacement: &McpServerReplace,
) -> Result<ConfigurationRevision, ConfigurationError> {
    Ok(ConfigurationRevision::from_bytes(&mcp_canonical_bytes(
        replacement,
    )?))
}

pub(super) fn environment_canonical_bytes(
    settings: &EnvironmentSettings,
) -> Result<Vec<u8>, ConfigurationError> {
    use toml_edit::{DocumentMut, value};

    let mut document = DocumentMut::new();
    document["provider"] = value(&settings.provider);
    if settings.allow_local {
        document["allow_local"] = value(true);
    }
    if let Some(cwd) = &settings.cwd {
        document["cwd"] = value(cwd);
    }
    append_image(document.as_table_mut(), settings)?;
    append_resources(document.as_table_mut(), settings);
    append_network(document.as_table_mut(), settings);
    append_lifecycle(document.as_table_mut(), settings);
    append_string_map(document.as_table_mut(), "labels", &settings.labels)?;
    append_string_map(document.as_table_mut(), "env", &settings.env)?;
    Ok(document.to_string().into_bytes())
}

fn append_image(
    root: &mut toml_edit::Table,
    settings: &EnvironmentSettings,
) -> Result<(), ConfigurationError> {
    if settings.image.docker.is_none() && settings.image.dockerfile.is_none() {
        return Ok(());
    }
    let table = ensure_table(root, "image")?;
    if let Some(docker) = &settings.image.docker {
        table["docker"] = toml_edit::value(docker);
    }
    if let Some(dockerfile) = &settings.image.dockerfile {
        table["dockerfile"] = toml_edit::value(dockerfile.inline_value()?);
    }
    Ok(())
}

fn append_resources(root: &mut toml_edit::Table, settings: &EnvironmentSettings) {
    if settings.resources.cpu.is_none()
        && settings.resources.memory.is_none()
        && settings.resources.disk.is_none()
    {
        return;
    }
    let mut table = toml_edit::Table::new();
    if let Some(cpu) = settings.resources.cpu {
        table["cpu"] = toml_edit::value(i64::from(cpu));
    }
    if let Some(memory) = settings.resources.memory {
        table["memory"] = toml_edit::value(memory.to_string());
    }
    if let Some(disk) = settings.resources.disk {
        table["disk"] = toml_edit::value(disk.to_string());
    }
    root["resources"] = toml_edit::Item::Table(table);
}

fn append_network(root: &mut toml_edit::Table, settings: &EnvironmentSettings) {
    if settings.network.mode == NetworkMode::AllowAll && settings.network.allow.is_empty() {
        return;
    }
    let mut table = toml_edit::Table::new();
    table["mode"] = toml_edit::value(settings.network.mode.as_str());
    if !settings.network.allow.is_empty() {
        let mut allow = toml_edit::Array::new();
        for cidr in &settings.network.allow {
            allow.push(cidr);
        }
        table["allow"] = toml_edit::Item::Value(toml_edit::Value::Array(allow));
    }
    root["network"] = toml_edit::Item::Table(table);
}

fn append_lifecycle(root: &mut toml_edit::Table, settings: &EnvironmentSettings) {
    if !settings.lifecycle.preserve
        && settings.lifecycle.stop_on_terminal
        && settings.lifecycle.auto_stop.is_none()
    {
        return;
    }
    let mut table = toml_edit::Table::new();
    if settings.lifecycle.preserve {
        table["preserve"] = toml_edit::value(true);
    }
    if !settings.lifecycle.stop_on_terminal {
        table["stop_on_terminal"] = toml_edit::value(false);
    }
    if let Some(auto_stop) = settings.lifecycle.auto_stop {
        table["auto_stop"] = toml_edit::value(auto_stop.to_string());
    }
    root["lifecycle"] = toml_edit::Item::Table(table);
}

fn append_string_map(
    root: &mut toml_edit::Table,
    name: &str,
    map: &HashMap<String, String>,
) -> Result<(), ConfigurationError> {
    if map.is_empty() {
        return Ok(());
    }
    let table = ensure_table(root, name)?;
    let sorted = map.iter().collect::<BTreeMap<_, _>>();
    for (key, value) in sorted {
        table[key] = toml_edit::value(value);
    }
    Ok(())
}

fn ensure_table<'a>(
    root: &'a mut toml_edit::Table,
    name: &str,
) -> Result<&'a mut toml_edit::Table, ConfigurationError> {
    if !root.contains_key(name) {
        root[name] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    root.get_mut(name)
        .and_then(toml_edit::Item::as_table_mut)
        .ok_or_else(|| ConfigurationError::store(ConfigurationKind::Environment))
}

pub(super) fn environment_revision(
    settings: &EnvironmentSettings,
) -> Result<ConfigurationRevision, ConfigurationError> {
    Ok(ConfigurationRevision::from_bytes(
        &environment_canonical_bytes(settings)?,
    ))
}
