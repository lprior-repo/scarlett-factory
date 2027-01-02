use std::sync::Arc;

use dioxus::prelude::*;

use super::super::{
    AccessContext,
    api::{
        ArtifactsSettings, DiskResources, Integration, ObjectStoreSettings, PlatformClient,
        ServerSettings, SystemInfo,
    },
    components::{
        Remote, badge, error_notice, intro, meter, muted, panel, row, shell, skeleton, use_remote,
    },
    format::{format_bytes, format_duration_ms, format_duration_secs},
};

fn project_shell(access: &AccessContext, title: &str, active: &str, body: Element) -> Element {
    shell(title, access.project_id.as_deref(), Some(active), body)
}

pub fn server_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let settings_project_id = project_id.clone();
    let settings = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = settings_project_id.clone();
        Box::pin(async move { client.server_settings(&project_id).await })
    });
    let load_client = client.clone();
    let info_project_id = project_id.clone();
    let info = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = info_project_id.clone();
        Box::pin(async move { client.system_info(&project_id).await })
    });
    let mut json = use_signal(|| false);
    let body = rsx! {
        div {
            div { class: "administration-settings-intro",
                p { "Server URLs, listen address, and scheduler limits. Edit via settings.toml; changes take effect on the next server restart." }
                div { role: "group", aria_label: "Settings view",
                    button { r#type: "button", aria_pressed: !json(), onclick: move |_| json.set(false), "Settings" }
                    button { r#type: "button", aria_pressed: json(), onclick: move |_| json.set(true), "JSON" }
                }
            }
            {remote_error(&settings, retry)}
            {remote_error(&info, retry)}
            if json() {
                if let Some(settings) = settings.data() {
                    pre { class: "administration-json-file", aria_label: "server-settings.json", "server-settings.json\n{serde_json::to_string_pretty(settings).unwrap_or_default()}" }
                }
            } else {
                {match settings.data() {
                    Some(settings) => server_panel(settings),
                    None if settings.error().is_none() => skeleton(),
                    None => rsx! {},
                }}
                {match info.data() {
                    Some(info) => system_panel(info),
                    None if info.error().is_none() => skeleton(),
                    None => rsx! {},
                }}
            }
        }
    };
    project_shell(&access, "Server", "Server", body)
}

fn server_panel(settings: &ServerSettings) -> Element {
    let server = &settings.server;
    let web_url = server.web.url.clone();
    let web_enabled = server.web.enabled;
    let api_url = server.api.url.clone();
    let (listen_badge, listen_value) = server.listen.badge_and_value();
    let listen_badge = listen_badge.to_owned();
    let listen_value = listen_value.to_owned();
    panel(
        "Server",
        rsx! {
            {row("Web URL", "Public URL for the browser UI.", rsx! {
                if web_enabled { a { href: "{web_url}", target: "_blank", rel: "noreferrer", "{web_url}" } } else { span { class: "administration-toggle", "Disabled" } }
            })}
            {row("API URL", "Base URL advertised to API clients.", rsx! {
                if let Some(url) = api_url { a { href: "{url}", target: "_blank", rel: "noreferrer", "{url}" } } else { {muted("Same origin")} }
            })}
            {row("Listen", "Address the API server is bound to.", rsx! {
                {badge(&listen_badge)} span { class: "administration-mono", title: "{listen_value}", "{listen_value}" }
            })}
            {row("Max concurrent runs", "Scheduler ceiling on simultaneous runs.", rsx! { span { class: "administration-number", "{server.scheduler.max_concurrent_runs}" } })}
        },
    )
}

fn system_panel(info: &SystemInfo) -> Element {
    let version = info.version.clone().unwrap_or_else(|| "Unknown".into());
    let os = info.os.clone().unwrap_or_else(|| "unknown".into());
    let arch = info.arch.clone().unwrap_or_else(|| "unknown".into());
    let uptime = info
        .uptime_secs
        .map(|seconds| format_duration_secs(seconds as f64))
        .unwrap_or_else(|| "Unknown".into());
    panel(
        "System",
        rsx! {
            {row("Scarlett version", "Version of the running Scarlett server.", rsx! { "{version}" })}
            {row("Operating system", "Operating system and CPU architecture reported by the server binary.", rsx! { {badge(&os)} {badge(&arch)} })}
            {row("Uptime", "Elapsed time since this server process started.", rsx! { "{uptime}" })}
        },
    )
}

pub fn integrations_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let integrations = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = project_id.clone();
        Box::pin(async move { client.integrations(&project_id).await })
    });
    let body = rsx! {
        div {
            {intro("External services connected to this server, computed from runtime configuration, vault credentials, and live connection state.")}
            {remote_error(&integrations, retry)}
            {match integrations.data() {
                Some(integrations) if integrations.iter().any(|item| item.provider == "github") && integrations.iter().any(|item| item.provider == "slack") => rsx! {
                    {integration_panel("Version Control", "GitHub", "App for repo access, checks, and PR automation.", integrations.iter().find(|item| item.provider == "github"))}
                    {integration_panel("Communication", "Slack", "Workspace app for run notifications and approvals.", integrations.iter().find(|item| item.provider == "slack"))}
                    {panel("Communication", coming_soon(&[("Microsoft Teams", "Channel app for run notifications and approvals."), ("Discord", "Server app for run notifications and approvals.")]))}
                },
                Some(integrations) if integrations.is_empty() => panel("Integrations", rsx! { p { class: "administration-empty", "No integrations available." } }),
                Some(_) => rsx! { {skeleton()} {skeleton()} },
                None if integrations.error().is_none() => rsx! { {skeleton()} {skeleton()} },
                None => rsx! {},
            }}
            {panel("Project Management", coming_soon(&[("Linear", "Sync runs with Linear issues and projects."), ("Jira", "Sync runs with Jira issues and projects.")]))}
        }
    };
    project_shell(&access, "Integrations", "Integrations", body)
}

fn integration_panel(
    title: &str,
    name: &str,
    help: &str,
    integration: Option<&Integration>,
) -> Element {
    let integration = integration.cloned();
    let enabled_label = if integration
        .as_ref()
        .is_some_and(|integration| integration.enabled)
    {
        "Enabled"
    } else {
        "Disabled"
    };
    let status = integration
        .as_ref()
        .and_then(Integration::status_label)
        .unwrap_or("Unknown")
        .to_owned();
    let detail = integration.as_ref().and_then(Integration::detail);
    panel(
        title,
        rsx! {
            {row(name, help, rsx! {
                span { class: "administration-toggle", aria_label: enabled_label, "{enabled_label}" }
                if integration.as_ref().is_some_and(|integration| integration.status != "disabled") { span { class: "administration-status", "{status}" } }
                if let Some(detail) = detail { span { class: "administration-mono", title: "{detail}", "{detail}" } }
            })}
        },
    )
}

fn coming_soon(items: &[(&str, &str)]) -> Element {
    rsx! {
        for (name, help) in items {
            {row(name, help, rsx! { {muted("Coming Soon")} })}
        }
    }
}

pub fn sandboxes_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let load_project_id = project_id.clone();
    let settings = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = load_project_id.clone();
        Box::pin(async move { client.server_settings(&project_id).await })
    });
    let body = rsx! {
        div {
            {intro("Runtime environments where workflow stages execute. Configured via settings.toml.")}
            {remote_error(&settings, retry)}
            {match settings.data() {
                Some(settings) => sandboxes_panel(&settings.server.sandbox.providers, &project_id),
                None if settings.error().is_none() => skeleton(),
                None => rsx! {},
            }}
        }
    };
    project_shell(&access, "Sandboxes", "Sandboxes", body)
}

fn sandboxes_panel(
    providers: &std::collections::BTreeMap<String, super::super::api::SandboxProviderSettings>,
    project_id: &str,
) -> Element {
    let mut expanded = use_signal(|| false);
    let toggle_label = if expanded() { "Hide" } else { "Show" };
    let enabled = providers
        .iter()
        .filter(|(_, provider)| provider.enabled)
        .collect::<Vec<_>>();
    let disabled = providers
        .iter()
        .filter(|(_, provider)| !provider.enabled)
        .collect::<Vec<_>>();
    let show_disabled = enabled.is_empty() || expanded();
    let show_toggle = !enabled.is_empty() && !disabled.is_empty();
    let units = if disabled.len() == 1 {
        "provider"
    } else {
        "providers"
    };
    panel(
        "Providers",
        rsx! {
            if providers.is_empty() { p { class: "administration-empty", "No sandbox providers available." } }
            for (id, provider) in enabled { {sandbox_row(id, provider.enabled, provider.plugin.as_ref().and_then(|plugin| plugin.path.as_deref()), project_id)} }
            if show_disabled {
                for (id, provider) in disabled.iter() { {sandbox_row(id, provider.enabled, provider.plugin.as_ref().and_then(|plugin| plugin.path.as_deref()), project_id)} }
            }
            if show_toggle {
                button { r#type: "button", aria_expanded: expanded(), onclick: move |_| expanded.toggle(),
                    "{toggle_label} {disabled.len()} disabled {units}"
                }
            }
        },
    )
}

fn sandbox_row(id: &str, enabled: bool, path: Option<&str>, project_id: &str) -> Element {
    let status = if enabled { "Enabled" } else { "Disabled" };
    let (name, description, secret) = match id {
        "local" => (
            "Local".to_owned(),
            "Run stages directly on the Scarlett host.".to_owned(),
            None,
        ),
        "docker" => (
            "Docker".to_owned(),
            "Run stages in isolated Docker containers on the host daemon.".to_owned(),
            None,
        ),
        "daytona" => (
            "Daytona".to_owned(),
            "Run stages in cloud sandboxes managed by Daytona.".to_owned(),
            Some("DAYTONA_API_KEY"),
        ),
        _ => (
            id.to_owned(),
            path.map(|path| format!("Sandbox plugin executable at {path}."))
                .unwrap_or_else(|| "Sandbox plugin executable resolved from PATH.".into()),
            None,
        ),
    };
    let secret_target = secret.map(|name| crate::Route::SettingsSecretsNew {
        project_id: project_id.to_owned(),
        name: Some(name.to_owned()),
    });
    rsx! {
        div { class: "administration-provider-row",
            span { class: "administration-provider-logo", aria_hidden: "true", "{name.chars().next().unwrap_or('?')}" }
            div { strong { "{name}" }, p { "{description}" } }
            div { "{status}" }
            if !enabled {
                if let Some(to) = secret_target.as_ref() {
                    a { href: format!("/dioxus{to}"), "Add secret →" }
                }
            }
        }
    }
}

pub fn security_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let settings = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = project_id.clone();
        Box::pin(async move { client.server_settings(&project_id).await })
    });
    let body = rsx! {
        div {
            {intro("Authentication methods and permitted GitHub usernames. Edit via settings.toml; changes take effect on the next server restart.")}
            {remote_error(&settings, retry)}
            {match settings.data() {
                Some(settings) => security_panel(settings),
                None if settings.error().is_none() => skeleton(),
                None => rsx! {},
            }}
        }
    };
    project_shell(&access, "Security", "Security", body)
}

fn security_panel(settings: &ServerSettings) -> Element {
    let methods = settings.server.auth.methods.clone();
    let usernames = settings.server.auth.github.allowed_usernames.clone();
    panel(
        "Security",
        rsx! {
            {row("Auth methods", "How users may sign in to this server.", rsx! {
                if methods.is_empty() { {muted("None configured")} } else {
                    for method in methods { {badge(&method)} }
                }
            })}
            {row("Allowed usernames", "GitHub usernames permitted to authenticate.", rsx! {
                if usernames.is_empty() { {muted("Anyone")} } else {
                    for name in usernames.iter().take(3) { {badge(name)} }
                    if usernames.len() > 3 { {muted(&format!("+{} more", usernames.len() - 3))} }
                }
            })}
        },
    )
}

pub fn storage_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let settings_project_id = project_id.clone();
    let settings = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = settings_project_id.clone();
        Box::pin(async move { client.server_settings(&project_id).await })
    });
    let load_client = client.clone();
    let resources_project_id = project_id.clone();
    let resources = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = resources_project_id.clone();
        Box::pin(async move { client.system_resources(&project_id).await })
    });
    let body = rsx! {
        div {
            {intro("Filesystem and object store locations for run state, the embedded database, and artifacts. Edit via settings.toml; changes take effect on the next server restart.")}
            {remote_error(&settings, retry)}
            {remote_error(&resources, retry)}
            {match (settings.data(), resources.data()) {
                (Some(settings), Some(resources)) => rsx! {
                    {storage_panel(&settings.server.storage.root, &resources.disk)}
                    {artifacts_panel(&settings.server.artifacts)}
                },
                (None, None) if settings.error().is_none() && resources.error().is_none() => rsx! { {skeleton()} {skeleton()} },
                _ => rsx! {},
            }}
        }
    };
    project_shell(&access, "Storage", "Storage", body)
}

fn storage_panel(root: &str, disk: &DiskResources) -> Element {
    let root = root.to_owned();
    let managed = format_bytes(disk.scarlett_managed_bytes);
    let reclaimable = format_bytes(disk.scarlett_reclaimable_bytes);
    panel(
        "Storage root",
        rsx! {
            {row("Path", "Filesystem path for run state and logs.", rsx! { span { class: "administration-mono", "{root}" } })}
            {row("Scarlett managed", "Bytes currently tracked under Scarlett storage.", rsx! { "{managed}" })}
            {row("Reclaimable", "Bytes Scarlett can reclaim by pruning inactive data.", rsx! { "{reclaimable}" })}
        },
    )
}

fn artifacts_panel(artifacts: &ArtifactsSettings) -> Element {
    let prefix = artifacts.prefix.clone();
    panel(
        "Artifacts",
        rsx! {
            {match &artifacts.store {
                ObjectStoreSettings::S3 { bucket, region, endpoint, path_style } => rsx! {
                    {row("Type", "Backend driver for this store.", rsx! { {badge("s3")} })}
                    {row("Bucket", "S3 bucket holding the objects.", rsx! { span { class: "administration-mono", "{bucket}" } })}
                    {row("Region", "AWS region the bucket lives in.", rsx! { span { class: "administration-mono", "{region}" } })}
                    if let Some(endpoint) = endpoint { {row("Endpoint", "Custom S3-compatible endpoint URL.", rsx! { span { class: "administration-mono", "{endpoint}" } })} }
                    if *path_style { {row("Path style", "Use path-style addressing instead of virtual-hosted.", rsx! { "Enabled" })} }
                },
                ObjectStoreSettings::Local { root } => rsx! {
                    {row("Type", "Backend driver for this store.", rsx! { {badge("local")} })}
                    {row("Root", "Filesystem directory holding the objects.", rsx! { span { class: "administration-mono", "{root}" } })}
                },
            }}
            {row("Prefix", "Key prefix appended to every object path.", rsx! {
                if prefix.is_empty() { {muted("None")} } else { span { class: "administration-mono", "{prefix}" } }
            })}
        },
    )
}

pub fn monitoring_screen(client: Arc<dyn PlatformClient>, access: AccessContext) -> Element {
    let retry = use_signal(|| 0_u64);
    let project_id = access.project_id.clone().unwrap_or_default();
    let load_client = client.clone();
    let settings_project_id = project_id.clone();
    let settings = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = settings_project_id.clone();
        Box::pin(async move { client.server_settings(&project_id).await })
    });
    let load_client = client.clone();
    let info_project_id = project_id.clone();
    let info = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = info_project_id.clone();
        Box::pin(async move { client.system_info(&project_id).await })
    });
    let load_client = client.clone();
    let resources_project_id = project_id.clone();
    let resources = use_remote(retry, move || {
        let client = load_client.clone();
        let project_id = resources_project_id.clone();
        Box::pin(async move { client.system_resources(&project_id).await })
    });
    let body = rsx! {
        div {
            {intro("Server-visible run concurrency, CPU, memory, and storage filesystem usage for this Scarlett process.")}
            {remote_error(&settings, retry)}
            {remote_error(&info, retry)}
            {remote_error(&resources, retry)}
            {match (settings.data(), info.data()) {
                (Some(settings), Some(info)) => {
                    let used = info.runs.as_ref().map_or(0, |runs| runs.scheduler_slots_used);
                    let max = settings.server.scheduler.max_concurrent_runs;
                    panel("Runs", row("Concurrency used", "Runs currently occupying scheduler slots.", meter((max > 0).then(|| used as f64 / max as f64 * 100.0), &format!("{used} / {max} slots used"))))
                },
                (None, None) if settings.error().is_none() && info.error().is_none() => skeleton(),
                _ => rsx! {},
            }}
            {match resources.data() {
                Some(resources) => rsx! {
                    {resource_panel("CPU", resources.cpu.supported, resources.cpu.unavailable_reason.clone(), resource_usage(resources.cpu.supported, resources.cpu.usage_percent, resources.cpu.usage_percent.map(|_| "Usage".into()), resources.cpu.usage_percent.is_none().then(|| "Collecting sample".into())), resources.cpu.sample_window_ms.map(|ms| format_duration_ms(ms, 0)))}
                    {memory_panel("Memory", resources.memory.supported, resources.memory.unavailable_reason.clone(), resources.memory.used_percent, resources.memory.used_bytes, resources.memory.total_bytes)}
                    {memory_panel("Disk", resources.disk.supported, resources.disk.unavailable_reason.clone(), resources.disk.used_percent, resources.disk.used_bytes, resources.disk.total_bytes)}
                    if !resources.notes.is_empty() {
                        {panel("Notes", rsx! { for note in resources.notes.iter().collect::<std::collections::BTreeSet<_>>() { {row("Note", "", rsx! { "{note}" })} } })}
                    }
                },
                None if resources.error().is_none() => rsx! { {skeleton()} {skeleton()} {skeleton()} },
                None => rsx! {},
            }}
        }
    };
    project_shell(&access, "Monitoring", "Monitoring", body)
}

fn resource_usage(
    supported: bool,
    percent: Option<f64>,
    label: Option<String>,
    collecting: Option<String>,
) -> Element {
    if !supported {
        return rsx! {};
    }
    if let Some(collecting) = collecting {
        return muted(&collecting);
    }
    meter(percent, label.as_deref().unwrap_or("Usage"))
}

fn resource_panel(
    title: &str,
    supported: bool,
    reason: Option<String>,
    usage: Element,
    sample: Option<String>,
) -> Element {
    if !supported {
        return unsupported_panel(title, reason);
    }
    let sample = sample.unwrap_or_else(|| "Unknown".into());
    panel(
        title,
        rsx! {
            {row("Usage", "Delta-based usage for the visible CPU set.", usage)}
            {row("Sample window", "Elapsed time since the previous CPU sample.", rsx! { "{sample}" })}
        },
    )
}

fn memory_panel(
    title: &str,
    supported: bool,
    reason: Option<String>,
    percent: Option<f64>,
    used: Option<u64>,
    total: Option<u64>,
) -> Element {
    if !supported {
        return unsupported_panel(title, reason);
    }
    let label = match (used, total) {
        (Some(used), Some(total)) => format!("{} / {}", format_bytes(used), format_bytes(total)),
        _ => "Usage".into(),
    };
    panel(
        title,
        row(
            "Usage",
            if title == "Memory" {
                "Memory used within the reported scope."
            } else {
                "Storage filesystem capacity used."
            },
            meter(percent, &label),
        ),
    )
}

fn unsupported_panel(title: &str, reason: Option<String>) -> Element {
    let reason = reason.unwrap_or_else(|| "Metric unavailable".into());
    panel(
        title,
        rsx! {
            {row("Status", "", rsx! { {badge("Unsupported")} })}
            {row("Reason", "", rsx! { "{reason}" })}
        },
    )
}

fn remote_error<T>(remote: &Remote<T>, mut retry: Signal<u64>) -> Element {
    match remote {
        Remote::Failed { error, retained } => error_notice(
            error,
            EventHandler::new(move |()| retry += 1),
            retained.is_some(),
        ),
        _ => rsx! {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::administration::{
        api::{
            ApiSettings, ArtifactsSettings, AuthSettings, CpuResources, DiskResources,
            GithubAuthSettings, IntegrationConnection, ListenSettings, MemoryResources,
            SandboxPluginSettings, SandboxProviderSettings, SandboxSettings, SchedulerSettings,
            ServerNamespace, StorageSettings, SystemResources, SystemRunCounts, WebSettings,
        },
        components::render,
    };
    use std::collections::BTreeMap;

    fn settings() -> ServerSettings {
        ServerSettings {
            server: ServerNamespace {
                listen: ListenSettings::Tcp {
                    address: "127.0.0.1:8080".into(),
                },
                api: ApiSettings { url: None },
                web: WebSettings {
                    enabled: true,
                    url: "https://factory.test".into(),
                },
                auth: AuthSettings {
                    methods: vec![],
                    github: GithubAuthSettings {
                        allowed_usernames: vec![],
                    },
                },
                sandbox: SandboxSettings {
                    providers: BTreeMap::new(),
                },
                storage: StorageSettings {
                    root: "/runs".into(),
                },
                artifacts: ArtifactsSettings {
                    prefix: String::new(),
                    store: ObjectStoreSettings::Local {
                        root: "/artifacts".into(),
                    },
                },
                scheduler: SchedulerSettings {
                    max_concurrent_runs: 8,
                },
            },
        }
    }

    #[test]
    fn server_rows_include_urls_listen_and_unknown_system_values() {
        let text = render(server_panel(&settings()));
        for expected in [
            "Web URL",
            "API URL",
            "Same origin",
            "Listen",
            "tcp",
            "127.0.0.1:8080",
            "Max concurrent runs",
            "8",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
        let info = SystemInfo {
            version: None,
            os: None,
            arch: None,
            uptime_secs: None,
            runs: Some(SystemRunCounts {
                scheduler_slots_used: 1,
            }),
        };
        let text = render(system_panel(&info));
        assert!(text.contains("Unknown"));
        assert!(text.contains("unknown"));
    }

    #[test]
    fn integration_requires_both_and_detail_order_matches_upstream() {
        let mut github = Integration {
            provider: "github".into(),
            enabled: true,
            configured: true,
            status: "connected".into(),
            missing_credentials: vec![],
            connection: None,
            metadata: BTreeMap::from([
                ("slug".into(), "factory".into()),
                ("app_id".into(), "42".into()),
            ]),
        };
        assert_eq!(github.detail().as_deref(), Some("app: factory"));
        let mut slack = Integration {
            provider: "slack".into(),
            enabled: true,
            configured: true,
            status: "missing_credentials".into(),
            missing_credentials: vec!["SLACK_TOKEN".into()],
            connection: Some(IntegrationConnection {
                kind: "socket_mode".into(),
                last_error: None,
            }),
            metadata: BTreeMap::from([("default_channel".into(), "runs".into())]),
        };
        assert_eq!(slack.detail().as_deref(), Some("missing: SLACK_TOKEN"));
        slack.connection.as_mut().unwrap().last_error = Some("offline".into());
        assert_eq!(slack.detail().as_deref(), Some("offline"));
        assert!(
            render(coming_soon(&[
                ("Microsoft Teams", "help"),
                ("Discord", "help"),
                ("Linear", "help"),
                ("Jira", "help")
            ]))
            .matches("Coming Soon")
            .count()
                == 4
        );
        github.status = "disabled".into();
        assert_eq!(github.status_label(), None);
    }

    #[test]
    fn sandbox_plugin_descriptions_and_security_defaults_render() {
        let with_path = render(sandbox_row("custom", false, Some("/bin/sandbox"), "f1"));
        assert!(with_path.contains("Sandbox plugin executable at /bin/sandbox."));
        let without_path = render(sandbox_row("custom", true, None, "f1"));
        assert!(without_path.contains("Sandbox plugin executable resolved from PATH."));
        let daytona = render(sandbox_row("daytona", false, None, "factory one"));
        assert!(
            daytona.contains("/factories/factory%20one/settings/secrets/new?name=DAYTONA_API_KEY")
        );
        let mut value = settings();
        let text = render(security_panel(&value));
        assert!(text.contains("None configured"));
        assert!(text.contains("Anyone"));
        value.server.auth.github.allowed_usernames = ["a", "b", "c", "d"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let text = render(security_panel(&value));
        assert!(text.contains("+1 more"));
    }

    #[test]
    fn storage_renders_local_and_s3_rows_and_empty_prefix() {
        let resources = SystemResources {
            cpu: CpuResources {
                supported: true,
                unavailable_reason: None,
                usage_percent: None,
                sample_window_ms: None,
            },
            memory: MemoryResources {
                supported: true,
                unavailable_reason: None,
                total_bytes: None,
                used_bytes: None,
                used_percent: None,
            },
            disk: DiskResources {
                supported: true,
                unavailable_reason: None,
                storage_path: "/runs".into(),
                total_bytes: None,
                used_bytes: None,
                used_percent: None,
                scarlett_managed_bytes: 1000,
                scarlett_reclaimable_bytes: 2000,
            },
            notes: vec![],
        };
        let text = render(storage_panel("/runs", &resources.disk));
        assert!(text.contains("1.00 KB"));
        assert!(text.contains("2.00 KB"));
        let local = render(artifacts_panel(&settings().server.artifacts));
        assert!(local.contains("Root"));
        assert!(local.contains("None"));
        let s3 = ArtifactsSettings {
            prefix: "runs".into(),
            store: ObjectStoreSettings::S3 {
                bucket: "bucket".into(),
                region: "region".into(),
                endpoint: None,
                path_style: true,
            },
        };
        let text = render(artifacts_panel(&s3));
        assert!(text.contains("Bucket"));
        assert!(text.contains("Region"));
        assert!(text.contains("Path style"));
    }

    #[test]
    fn monitoring_handles_zero_limit_collecting_unsupported_and_empty_notes() {
        assert!(render(meter(None, "0 / 0 slots used")).contains("Not available"));
        assert!(render(meter(Some(140.0), "Usage")).contains("100%"));
        assert!(
            render(resource_usage(
                true,
                None,
                None,
                Some("Collecting sample".into())
            ))
            .contains("Collecting sample")
        );
        let unsupported = render(unsupported_panel("CPU", None));
        assert!(unsupported.contains("Unsupported"));
        assert!(unsupported.contains("Metric unavailable"));
    }

    #[test]
    fn sandbox_settings_deserialize_plugin_path() {
        let provider: SandboxProviderSettings = serde_json::from_value(
            serde_json::json!({"enabled":false,"plugin":{"path":"/bin/custom"}}),
        )
        .unwrap();
        assert_eq!(
            provider.plugin,
            Some(SandboxPluginSettings {
                path: Some("/bin/custom".into())
            })
        );
    }
}
