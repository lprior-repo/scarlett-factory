use dioxus::prelude::*;
use serde::Deserialize;
use std::collections::BTreeMap;

use super::{ClientError, Registration, empty_state, error_state, loading_state};
use crate::{routes::Route, workflow_runs::WorkflowSegment};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxMode {
    Terminal,
    Services,
    Filesystem,
    Vnc,
}

impl SandboxMode {
    pub const ALL: [Self; 4] = [Self::Terminal, Self::Services, Self::Filesystem, Self::Vnc];

    pub fn normalize(value: Option<&str>, provider: Option<&str>) -> Self {
        match value {
            Some("services") => Self::Services,
            Some("filesystem") => Self::Filesystem,
            Some("vnc") if vnc_tab_available(provider) => Self::Vnc,
            _ => Self::Terminal,
        }
    }

    pub fn query(self) -> Option<&'static str> {
        match self {
            Self::Terminal => None,
            Self::Services => Some("services"),
            Self::Filesystem => Some("filesystem"),
            Self::Vnc => Some("vnc"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Services => "Services",
            Self::Filesystem => "Filesystem",
            Self::Vnc => "VNC",
        }
    }
}

pub fn vnc_tab_available(provider: Option<&str>) -> bool {
    provider.is_none_or(|provider| provider == "daytona")
}

pub fn mode_query(mode: SandboxMode) -> String {
    mode.query()
        .map(|mode| format!("?mode={mode}"))
        .unwrap_or_default()
}

pub fn terminal_ws_url(host: &str, https: bool, run_id: &str) -> String {
    let protocol = if https { "wss" } else { "ws" };
    format!(
        "{protocol}://{host}/api/v1/runs/{}/terminal",
        super::api::encode(run_id)
    )
}

pub fn access_label(provider: Option<&str>) -> Option<&'static str> {
    match provider {
        Some("daytona") => Some("SSH"),
        Some("docker") => Some("Exec"),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct SandboxDetails {
    pub sandbox: Sandbox,
    pub status: SandboxStatus,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct Sandbox {
    pub provider: String,
    pub runtime: SandboxRuntime,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub ready_duration_ms: Option<u64>,
    #[serde(default)]
    pub retained: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct SandboxRuntime {
    pub id: String,
    pub working_directory: String,
    pub repo_cloned: Option<bool>,
    pub clone_origin_url: Option<String>,
    pub clone_branch: Option<String>,
    #[serde(default)]
    pub workspace_root: Option<String>,
    #[serde(default)]
    pub repos_root: Option<String>,
    #[serde(default)]
    pub primary_repo_path: Option<String>,
    #[serde(default)]
    pub primary_repo_link: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct SandboxStatus {
    pub id: String,
    pub state: String,
    #[serde(default)]
    pub provider_state: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub sandbox_kind: Option<String>,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub resources: Option<SandboxResources>,
    #[serde(default)]
    pub network: Option<NetworkPolicy>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "snake_case")]
pub struct SandboxResources {
    pub cpu_cores: Option<f64>,
    pub memory_mb: Option<u64>,
    pub disk_mb: Option<u64>,
    pub gpus: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum NetworkPolicy {
    Name(String),
    Cidr { cidr_allow_list: CidrAllowList },
    Domain { domain_allow_list: DomainAllowList },
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CidrAllowList {
    pub cidrs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct DomainAllowList {
    pub domains: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct SandboxService {
    pub port: u16,
    pub addresses: Vec<String>,
    pub processes: Vec<String>,
    pub preview_supported: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct SandboxFileEntry {
    pub name: String,
    pub is_dir: bool,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct VncPreview {
    pub url: String,
    pub provider: String,
    pub port: u16,
    pub expires_in_secs: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VncError {
    pub title: &'static str,
    pub description: String,
    pub recoverable: bool,
}

pub fn describe_vnc_error(error: &ClientError) -> VncError {
    let (title, fallback, recoverable) = match error.status {
        Some(501) => (
            "VNC not available",
            "This sandbox provider does not expose a VNC desktop.",
            false,
        ),
        Some(404) => ("Run not found", "This run no longer has a sandbox.", false),
        Some(409) => (
            "VNC unavailable",
            "Could not start the sandbox VNC service. The sandbox may not be running, or Computer Use failed to start.",
            true,
        ),
        _ => ("VNC unavailable", "Could not load the VNC preview.", true),
    };
    VncError {
        title,
        description: error.description(fallback),
        recoverable,
    }
}

pub fn state_label(state: &str) -> &str {
    match state {
        "creating" => "Creating",
        "starting" => "Starting",
        "running" => "Running",
        "stopping" => "Stopping",
        "stopped" => "Stopped",
        "pausing" => "Pausing",
        "paused" => "Paused",
        "resuming" => "Resuming",
        "archiving" => "Archiving",
        "archived" => "Archived",
        "restoring" => "Restoring",
        "resizing" => "Resizing",
        "forking" => "Forking",
        "snapshotting" => "Snapshotting",
        "deleting" => "Deleting",
        "deleted" => "Deleted",
        "error" => "Error",
        _ => "Unknown",
    }
}

pub fn network_description(
    policy: Option<&NetworkPolicy>,
) -> (String, Option<(&'static str, String)>) {
    match policy {
        None => ("Unknown".to_owned(), None),
        Some(NetworkPolicy::Name(name)) => (
            match name.as_str() {
                "provider_default" => "Provider default",
                "allow_all" => "Allow all",
                "block" => "Blocked",
                other => other,
            }
            .to_owned(),
            None,
        ),
        Some(NetworkPolicy::Cidr { cidr_allow_list }) => (
            "CIDR allow list".to_owned(),
            Some(("Allowed CIDRs", cidr_allow_list.cidrs.join(", "))),
        ),
        Some(NetworkPolicy::Domain { domain_allow_list }) => (
            "Domain allow list".to_owned(),
            Some(("Allowed domains", domain_allow_list.domains.join(", "))),
        ),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

pub const TEXT_PREVIEW_BYTE_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilePreview {
    Loading,
    Text(String),
    Empty,
    Binary,
    TooLarge(u64),
    Error(String),
}

pub fn declared_preview(size: Option<u64>) -> Option<FilePreview> {
    size.filter(|size| *size as usize > TEXT_PREVIEW_BYTE_LIMIT)
        .map(FilePreview::TooLarge)
}

pub fn classify_preview(bytes: &[u8]) -> FilePreview {
    if bytes.len() > TEXT_PREVIEW_BYTE_LIMIT {
        return FilePreview::TooLarge(bytes.len() as u64);
    }
    if bytes.is_empty() {
        return FilePreview::Empty;
    }
    if bytes.iter().take(8 * 1024).any(|byte| *byte == 0) {
        return FilePreview::Binary;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => FilePreview::Text(text.to_owned()),
        Err(_) => FilePreview::Binary,
    }
}

pub fn join_path(parent: &str, child: &str) -> String {
    if child.is_empty() {
        return parent.to_owned();
    }
    if parent.is_empty() || parent == "/" {
        format!("/{child}")
    } else {
        format!("{parent}/{child}")
    }
}

pub fn parent_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(index) => trimmed[..index].to_owned(),
    }
}

pub fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("/")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Breadcrumb {
    pub name: String,
    pub path: String,
}

pub fn breadcrumbs(path: &str) -> Vec<Breadcrumb> {
    let mut result = vec![Breadcrumb {
        name: "/".to_owned(),
        path: "/".to_owned(),
    }];
    let mut current = String::new();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        current.push('/');
        current.push_str(segment);
        result.push(Breadcrumb {
            name: segment.to_owned(),
            path: current.clone(),
        });
    }
    result
}

#[component]
pub fn SandboxScreen(
    registration: Registration,
    project_id: Option<String>,
    workflow_id: String,
    run_id: String,
    mode: Option<String>,
) -> Element {
    let details = registration.sandbox.clone();
    let run = run_id.clone();
    let mut details_resource = use_resource(move || {
        let details = details.clone();
        let run = run.clone();
        async move { details.details(&run).await }
    });
    let provider = details_resource
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(Option::as_ref)
        .map(|details| details.sandbox.provider.clone());
    let selected: SandboxMode = SandboxMode::normalize(mode.as_deref(), provider.as_deref());
    let navigator = use_navigator();
    let toggle = || {
        let navigator = navigator;
        let workflow_id = workflow_id.clone();
        let run_id = run_id.clone();
        let project_id = project_id.clone();
        rsx! {
            ModeToggle { selected, provider: provider.clone(), onchange: EventHandler::new(move |mode: SandboxMode| {
                let route = Route::RunSandbox {
                    workflow_id: WorkflowSegment(workflow_id.clone()),
                    run_id: WorkflowSegment(run_id.clone()),
                    mode: mode.query().map(str::to_owned),
                };
                let route = match project_id.as_deref() {
                    Some(project_id) => route.in_project(project_id),
                    None => route,
                };
                navigator.replace(route);
            }) }
        }
    };
    rsx! {
        div { class: "flex min-h-0 flex-1 flex-col gap-4 lg:flex-row",
            aside { class: "w-full shrink-0 overflow-y-auto lg:w-80",
                match &*details_resource.read() {
                    None => rsx! { {loading_state("Loading sandbox…")} },
                    Some(Err(error)) => rsx! {
                        {error_state("Sandbox unavailable", &error.description("Could not load sandbox details."), Some(move |_| details_resource.restart()))}
                    },
                    Some(Ok(None)) => rsx! { {empty_state("No sandbox", "This run has no sandbox or its provider does not expose details.")} },
                    Some(Ok(Some(details))) => rsx! { SandboxDetailsView { details: details.clone() } },
                }
            }
            main { class: "min-w-0 flex-1 border-line lg:border-l lg:pl-6",
                match selected {
                    SandboxMode::Terminal => rsx! {
                        super::terminal::TerminalView {
                            registration: registration.clone(),
                            project_id: project_id.clone(),
                            run_id: run_id.clone(),
                            workflow_id: Some(workflow_id.clone()),
                            leading: Some(toggle()),
                            chromeless: false,
                            details: details_resource,
                        }
                    },
                    SandboxMode::Services => rsx! { ServicesPanel { registration: registration.clone(), run_id: run_id.clone(), leading: toggle() } },
                    SandboxMode::Filesystem => {
                        let start_directory = provider_details_directory(&details_resource);
                        rsx! { FilesystemPanel { key: "{start_directory}", registration: registration.clone(), run_id: run_id.clone(), initial_directory: start_directory, leading: toggle() } }
                    },
                    SandboxMode::Vnc => rsx! { VncPanel { key: "{run_id}/{provider:?}", registration: registration.clone(), run_id: run_id.clone(), provider: provider.clone(), leading: toggle() } },
                }
            }
        }
    }
}

#[component]
fn ModeToggle(
    selected: SandboxMode,
    provider: Option<String>,
    onchange: EventHandler<SandboxMode>,
) -> Element {
    rsx! {
        div { role: "tablist", aria_label: "Sandbox view", class: "flex shrink-0 flex-wrap items-center gap-1 rounded-md border border-line bg-panel p-1",
            for mode in SandboxMode::ALL {
                if mode != SandboxMode::Vnc || vnc_tab_available(provider.as_deref()) {
                    button {
                        key: "{mode:?}",
                        r#type: "button",
                        role: "tab",
                        aria_selected: selected == mode,
                        class: if selected == mode { "rounded bg-overlay px-3 py-1 text-xs text-fg" } else { "rounded px-3 py-1 text-xs text-fg-3 hover:bg-overlay" },
                        onclick: move |_| onchange.call(mode),
                        "{mode.label()}"
                    }
                }
            }
        }
    }
}

#[component]
fn SandboxDetailsView(details: SandboxDetails) -> Element {
    let status = &details.status;
    let sandbox = &details.sandbox;
    let runtime = &sandbox.runtime;
    let id = if status.id.is_empty() {
        Some(&runtime.id)
    } else {
        Some(&status.id)
    };
    let region = status
        .region
        .clone()
        .or_else(|| (sandbox.provider == "docker").then(|| "local".to_owned()));
    let image = status
        .image
        .as_ref()
        .or(status.snapshot.as_ref())
        .or(sandbox.image.as_ref())
        .or(sandbox.snapshot.as_ref());
    let (policy, entries) = network_description(status.network.as_ref());
    rsx! {
        div { class: "space-y-4",
            div { class: "rounded-md border border-line bg-panel p-3 text-sm",
                span { class: "font-mono text-xs uppercase", "{sandbox.provider}" }
                output { class: "ml-3", "{state_label(&status.state)}" }
                if let Some(native) = &status.provider_state {
                    if !native.eq_ignore_ascii_case(&status.state) { span { " ({native})" } }
                }
            }
            DetailsPanel { title: "Overview",
                DetailRow { label: "ID", value: id.cloned().unwrap_or_else(|| "—".to_owned()) }
                DetailRow { label: "Working directory", value: runtime.working_directory.clone() }
                DetailRow { label: "Region", value: region.unwrap_or_else(|| "—".to_owned()) }
                DetailRow { label: "Image", value: image.cloned().unwrap_or_else(|| "—".to_owned()) }
                if let Some(kind) = &status.sandbox_kind { DetailRow { label: "Kind", value: kind.clone() } }
                DetailRow { label: "Ready in", value: sandbox.ready_duration_ms.map(|value| format!("{value} ms")).unwrap_or_else(|| "—".to_owned()) }
                DetailRow { label: "Retained", value: sandbox.retained.map(|value| if value { "Yes" } else { "No" }.to_owned()).unwrap_or_else(|| "—".to_owned()) }
                if let Some(url) = &status.web_url {
                    a { href: url.clone(), target: "_blank", rel: "noopener noreferrer", "Open in {sandbox.provider}" }
                }
            }
            DetailsPanel { title: "Resources",
                if let Some(resources) = &status.resources {
                    DetailRow { label: "CPU", value: resources.cpu_cores.map(|value| value.to_string()).unwrap_or_else(|| "—".to_owned()) }
                    DetailRow { label: "Memory", value: resources.memory_mb.map(|value| format_bytes(value * 1024 * 1024)).unwrap_or_else(|| "—".to_owned()) }
                    DetailRow { label: "Disk", value: resources.disk_mb.map(|value| format_bytes(value * 1024 * 1024)).unwrap_or_else(|| "—".to_owned()) }
                    if let Some(gpus) = resources.gpus { DetailRow { label: "GPUs", value: gpus.to_string() } }
                }
            }
            DetailsPanel { title: "Network",
                DetailRow { label: "Policy", value: policy }
                if let Some((label, values)) = entries { DetailRow { label, value: if values.is_empty() { "—".to_owned() } else { values } } }
            }
            DetailsPanel { title: "Labels",
                if status.labels.is_empty() { p { "No labels" } }
                for (key, value) in &status.labels { DetailRow { label: key.clone(), value: value.clone() } }
            }
            DetailsPanel { title: "Timestamps",
                DetailRow { label: "Created", value: status.created_at.clone().unwrap_or_else(|| "—".to_owned()) }
                DetailRow { label: "Last updated", value: status.updated_at.clone().unwrap_or_else(|| "—".to_owned()) }
            }
        }
    }
}

#[component]
fn DetailsPanel(title: String, children: Element) -> Element {
    rsx! { section { class: "overflow-hidden rounded-md border border-line", h2 { class: "border-b border-line bg-panel px-4 py-2 text-xs", "{title}" } div { class: "divide-y divide-line", {children} } } }
}

#[component]
fn DetailRow(label: String, value: String) -> Element {
    rsx! { div { class: "flex items-center justify-between gap-4 px-4 py-2 text-sm", span { class: "text-fg-3", "{label}" } span { class: "text-right font-mono text-xs", "{value}" } } }
}

#[component]
fn ServicesPanel(registration: Registration, run_id: String, leading: Element) -> Element {
    let mut revision = use_signal(|| 0_u64);
    let api = registration.sandbox.clone();
    let id = run_id.clone();
    let services = use_resource(move || {
        revision.read();
        let api = api.clone();
        let id = id.clone();
        async move { api.services(&id).await }
    });
    let pending = use_signal(|| None::<u16>);
    let preview_error = use_signal(|| None::<ClientError>);
    let service_result = services.read().as_ref().cloned();
    rsx! {
        section { class: "flex min-h-0 flex-1 flex-col gap-3", aria_label: "Sandbox services",
            h2 { class: "sr-only", "Sandbox services" }
            div { class: "flex flex-wrap items-center gap-2",
                {leading}
                span { class: "flex-1" }
                button { r#type: "button", aria_label: "Refresh services", title: "Refresh", class: "rounded border px-2 py-1 text-xs", onclick: move |_| *revision.write() += 1, "Refresh" }
            }
            if let Some(error) = preview_error.read().as_ref() {
                {error_state("Preview unavailable", &error.description("Could not generate preview URL."), None::<fn(Event<MouseData>)>)}
            }
            div { class: "min-w-0 overflow-x-auto rounded-md border border-line",
                table { class: "w-full text-left text-sm",
                    thead { tr { class: "border-b border-line bg-panel text-xs", th { class: "p-3", "Port" } th { class: "p-3", "Bindings" } th { class: "p-3", "Process" } th { class: "p-3", span { class: "sr-only", "Actions" } } } }
                    tbody { class: "divide-y divide-line",
                        match service_result {
                            None => rsx! { tr { td { colspan: 4, class: "p-3", {loading_state("Loading services…")} } } },
                            Some(Err(error)) => rsx! { tr { td { colspan: 4, class: "p-3", {error_state("Something went wrong", &error.description("Could not load services."), Some(move |_| *revision.write() += 1))} } } },
                            Some(Ok(rows)) if rows.is_empty() => rsx! { tr { td { colspan: 4, class: "p-3", {empty_state("No services", "No background services are listening in this sandbox.")} } } },
                            Some(Ok(rows)) => rsx! {
                                for service in rows {
                                    ServiceRow {
                                        key: "{service.port}",
                                        service,
                                        registration: registration.clone(),
                                        run_id: run_id.clone(),
                                        pending,
                                        preview_error,
                                    }
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ServiceRow(
    service: SandboxService,
    registration: Registration,
    run_id: String,
    mut pending: Signal<Option<u16>>,
    mut preview_error: Signal<Option<ClientError>>,
) -> Element {
    let port = service.port;
    let api = registration.sandbox.clone();
    rsx! {
        tr {
            td { class: "p-3 font-mono", "{port}" }
            td { class: "p-3", "{service.addresses.join(\", \")}" }
            td { class: "p-3", "{service.processes.join(\", \")}" }
            td { class: "p-3 text-right",
                if service.preview_supported {
                    button {
                        r#type: "button",
                        class: "rounded border px-2 py-1 text-xs disabled:opacity-50",
                        disabled: *pending.read() == Some(port),
                        onclick: move |_| {
                            pending.set(Some(port));
                            preview_error.set(None);
                            let api = api.clone();
                            let run_id = run_id.clone();
                            spawn(async move {
                                match api.preview(&run_id, port).await {
                                    Ok(url) => {
                                        if let Some(window) = web_sys::window() {
                                            let _ = window.open_with_url_and_target_and_features(&url, "_blank", "noopener,noreferrer");
                                        }
                                        pending.set(None);
                                    }
                                    Err(error) => {
                                        preview_error.set(Some(error));
                                        pending.set(None);
                                    }
                                }
                            });
                        },
                        if *pending.read() == Some(port) { "Opening…" } else { "Preview" }
                    }
                }
            }
        }
    }
}

fn provider_details_directory(
    details: &Resource<Result<Option<SandboxDetails>, ClientError>>,
) -> String {
    details
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(Option::as_ref)
        .map(|details| details.sandbox.runtime.working_directory.clone())
        .filter(|directory| !directory.is_empty())
        .unwrap_or_else(|| "/".to_owned())
}

#[component]
fn FilesystemPanel(
    registration: Registration,
    run_id: String,
    initial_directory: String,
    leading: Element,
) -> Element {
    let mut directory = use_signal(|| initial_directory);
    let mut selected = use_signal(|| None::<SandboxFileEntry>);
    let mut revision = use_signal(|| 0_u64);
    let api = registration.sandbox.clone();
    let id = run_id.clone();
    let dir = directory.read().clone();
    let listing = use_resource(move || {
        revision.read();
        let api = api.clone();
        let id = id.clone();
        let path = directory.read().clone();
        async move { api.files(&id, &path).await }
    });
    let crumbs = breadcrumbs(&directory.read());
    let crumb_count = crumbs.len();
    let listing_result = listing.read().as_ref().cloned();
    let preview = selected.read().as_ref().map(|entry| {
        (
            entry.clone(),
            entry.path.clone().unwrap_or_else(|| entry.name.clone()),
        )
    });
    rsx! {
        section { class: "flex min-h-0 flex-1 flex-col gap-3", aria_label: "Filesystem",
            h2 { class: "text-sm font-medium", "Filesystem" }
            div { class: "flex flex-wrap items-center gap-2",
                {leading}
                nav { aria_label: "Sandbox path", class: "flex min-w-0 flex-1 flex-wrap items-center gap-1 text-xs",
                    for (index, crumb) in crumbs.into_iter().enumerate() {
                        CrumbButton {
                            key: "{crumb.path}",
                            crumb,
                            current: index + 1 == crumb_count,
                            directory,
                            selected,
                        }
                    }
                }
                button { r#type: "button", aria_label: "Up one level", disabled: directory.read().as_str() == "/", class: "rounded border px-2 py-1 text-xs disabled:opacity-40", onclick: move |_| { let parent = parent_path(&directory.read()); directory.set(parent); selected.set(None); }, "Up" }
                button { r#type: "button", aria_label: "Refresh directory listing", class: "rounded border px-2 py-1 text-xs", onclick: move |_| *revision.write() += 1, "Refresh" }
            }
            div { class: "grid min-h-0 flex-1 grid-cols-1 gap-4 rounded-md border border-line p-3 lg:grid-cols-[18rem_1fr]",
                div { class: "min-w-0 overflow-auto",
                    match listing_result {
                        None => rsx! { {loading_state(&format!("Listing {dir}…"))} },
                        Some(Err(error)) => rsx! { {error_state("Listing unavailable", &error.description("Could not load directory listing."), Some(move |_| *revision.write() += 1))} },
                        Some(Ok(entries)) if entries.is_empty() => rsx! { output { class: "p-3 text-sm text-fg-3", "Empty directory" } },
                        Some(Ok(entries)) => rsx! {
                            ul { class: "space-y-1",
                                for entry in entries {
                                    FileEntryButton {
                                        key: "{entry.name}",
                                        entry,
                                        directory,
                                        selected,
                                    }
                                }
                            }
                        },
                    }
                }
                div { class: "min-w-0 overflow-auto border-line lg:border-l lg:pl-4",
                    if let Some((entry, preview_path)) = preview {
                        FilePreviewPane {
                            key: "{run_id}/{preview_path}",
                            registration: registration.clone(),
                            run_id: run_id.clone(),
                            entry,
                        }
                    } else {
                        {empty_state("No file selected", "Select a file from the directory listing to preview its contents.")}
                    }
                }
            }
        }
    }
}

#[component]
fn CrumbButton(
    crumb: Breadcrumb,
    current: bool,
    mut directory: Signal<String>,
    mut selected: Signal<Option<SandboxFileEntry>>,
) -> Element {
    let path = crumb.path.clone();
    rsx! {
        button {
            r#type: "button",
            aria_current: current.then_some("location"),
            class: "rounded px-1 py-0.5 hover:bg-overlay",
            onclick: move |_| {
                directory.set(path.clone());
                selected.set(None);
            },
            "{crumb.name}"
        }
    }
}

#[component]
fn FileEntryButton(
    entry: SandboxFileEntry,
    mut directory: Signal<String>,
    mut selected: Signal<Option<SandboxFileEntry>>,
) -> Element {
    let action_entry = entry.clone();
    rsx! {
        li {
            button {
                r#type: "button",
                class: "w-full truncate rounded px-2 py-1 text-left text-sm hover:bg-overlay focus-visible:outline focus-visible:outline-2",
                onclick: move |_| {
                    let path = join_path(&directory.read(), &action_entry.name);
                    if action_entry.is_dir {
                        directory.set(path);
                        selected.set(None);
                    } else {
                        selected.set(Some(SandboxFileEntry { path: Some(path), ..action_entry.clone() }));
                    }
                },
                "{entry.name}"
                if entry.is_dir { "/" }
            }
        }
    }
}

#[component]
fn FilePreviewPane(registration: Registration, run_id: String, entry: SandboxFileEntry) -> Element {
    let declared = declared_preview(entry.size);
    let skip_fetch = declared.is_some();
    let api = registration.sandbox.clone();
    let id = run_id.clone();
    let directory_path = entry.path.clone().unwrap_or_else(|| entry.name.clone());
    let full_path = directory_path.clone();
    let resource_path = full_path.clone();
    let file = use_resource(move || {
        let api = api.clone();
        let id = id.clone();
        let path = resource_path.clone();
        async move {
            if skip_fetch {
                Ok(Vec::new())
            } else {
                api.file(&id, &path).await
            }
        }
    });
    let mut downloading = use_signal(|| false);
    let mut download_error = use_signal(|| None::<String>);
    let preview = if let Some(preview) = declared {
        preview
    } else {
        match &*file.read() {
            None => FilePreview::Loading,
            Some(Err(error)) => FilePreview::Error(error.description("Could not load file.")),
            Some(Ok(bytes)) => classify_preview(bytes),
        }
    };
    rsx! {
        div { class: "flex min-h-0 flex-col gap-3",
            div { class: "flex flex-wrap items-center gap-3 border-b border-line pb-2",
                h3 { class: "min-w-0 flex-1 truncate font-mono text-sm", title: full_path.clone(), "{entry.name}" }
                if let Some(size) = entry.size { span { class: "text-xs text-fg-3", "{format_bytes(size)}" } }
                button {
                    r#type: "button",
                    aria_label: "Download {entry.name}",
                    class: "rounded border px-2 py-1 text-xs",
                    disabled: *downloading.read(),
                    onclick: move |_| {
                        if *downloading.peek() { return; }
                        downloading.set(true);
                        download_error.set(None);
                        let api = registration.sandbox.clone();
                        let id = run_id.clone();
                        let path = full_path.clone();
                        let name = entry.name.clone();
                        spawn(async move {
                            let result = match api.file(&id, &path).await {
                                Ok(bytes) => download_bytes(&bytes, &name),
                                Err(error) => Err(error),
                            };
                            downloading.set(false);
                            if let Err(error) = result {
                                download_error.set(Some(error.description("Could not download file.")));
                            }
                        });
                    },
                    "Download"
                }
            }
            match preview {
                FilePreview::Loading => rsx! { {loading_state("Loading file…")} },
                FilePreview::Text(text) => rsx! { pre { class: "overflow-auto text-xs", code { "{text}" } } },
                FilePreview::Empty => rsx! { {empty_state("Empty file", "This file has no contents.")} },
                FilePreview::Binary => rsx! { {empty_state("Binary file", "No inline preview is available for this file. Use the Download button to fetch the raw bytes.")} },
                FilePreview::TooLarge(size) => rsx! { {empty_state("File too large to preview", &format!("{size} exceeds the inline preview limit. Use the Download button to fetch the raw file."))} },
                FilePreview::Error(message) => rsx! { {error_state("File unavailable", &message, None::<fn(Event<MouseData>)>)} },
            }
            if let Some(message) = download_error.read().as_ref() {
                p { role: "alert", class: "text-sm text-coral", "{message}" }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn download_bytes(bytes: &[u8], name: &str) -> Result<(), super::ClientError> {
    use wasm_bindgen::JsCast;
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::new();
    parts.push(array.as_ref());
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts)
        .map_err(|error| super::ClientError::transport(format!("{error:?}")))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|error| super::ClientError::transport(format!("{error:?}")))?;
    let result = (|| {
        let document = web_sys::window()
            .and_then(|window| window.document())
            .ok_or_else(|| {
                super::ClientError::transport("Browser document is unavailable.".to_owned())
            })?;
        let anchor = document
            .create_element("a")
            .map_err(|error| super::ClientError::transport(format!("{error:?}")))?
            .dyn_into::<web_sys::HtmlAnchorElement>()
            .map_err(|error| super::ClientError::transport(format!("{error:?}")))?;
        anchor.set_href(&url);
        anchor.set_download(name);
        anchor.click();
        Ok(())
    })();
    let _ = web_sys::Url::revoke_object_url(&url);
    result
}

#[cfg(not(target_arch = "wasm32"))]
fn download_bytes(_bytes: &[u8], _name: &str) -> Result<(), super::ClientError> {
    Err(super::ClientError::transport(
        "Downloads are only available in the browser.".to_owned(),
    ))
}

#[component]
fn VncPanel(
    registration: Registration,
    run_id: String,
    provider: Option<String>,
    leading: Element,
) -> Element {
    let supported = provider.as_deref() == Some("daytona");
    let mut revision = use_signal(|| 0_u64);
    let api = registration.sandbox.clone();
    let id = run_id.clone();
    let vnc = use_resource(move || {
        revision.read();
        let api = api.clone();
        let id = id.clone();
        async move {
            if supported {
                api.vnc(&id).await
            } else {
                Err(ClientError::http(501, None))
            }
        }
    });
    let (label, tone) = match &*vnc.read() {
        _ if !supported => ("Unsupported", "error"),
        None => ("Connecting", "connecting"),
        Some(Err(_)) => ("Error", "error"),
        Some(Ok(_)) => ("Connected", "connected"),
    };
    rsx! {
        section { class: "flex min-h-0 flex-1 flex-col gap-3", aria_label: "VNC desktop",
            h2 { class: "text-sm font-medium", "VNC desktop" }
            div { class: "flex flex-wrap items-center gap-2",
                {leading}
                {super::status_pill(label, provider.as_deref(), tone)}
                span { class: "flex-1" }
                if let Some(Ok(preview)) = vnc.read().as_ref() {
                    a { aria_label: "Open VNC desktop in new tab", href: preview.url.clone(), target: "_blank", rel: "noreferrer", class: "rounded border px-2 py-1 text-xs", "Open in new tab" }
                }
                button { r#type: "button", aria_label: "Reconnect VNC", disabled: !supported, class: "rounded border px-2 py-1 text-xs disabled:opacity-40", onclick: move |_| *revision.write() += 1, "Reconnect" }
            }
            div { class: "min-h-0 flex-1 overflow-auto rounded-md border border-line",
                if !supported {
                    {empty_state("VNC desktop unavailable", &provider.as_ref().map(|provider| format!("The {provider} sandbox provider does not expose a VNC desktop. Use Daytona for remote desktop access.")).unwrap_or_else(|| "Waiting for sandbox details. The VNC desktop is only available for Daytona-hosted sandboxes.".to_owned()))}
                } else {
                    match &*vnc.read() {
                        None => rsx! { {loading_state("Connecting to sandbox desktop…")} },
                        Some(Err(error)) => {
                            let described = describe_vnc_error(error);
                            rsx! { {error_state(described.title, &described.description, described.recoverable.then(|| move |_| *revision.write() += 1))} }
                        }
                        Some(Ok(preview)) => rsx! {
                            iframe {
                                class: "h-full min-h-96 w-full",
                                title: "Sandbox VNC desktop",
                                src: preview.url.clone(),
                                "sandbox": "allow-forms allow-pointer-lock allow-same-origin allow-scripts",
                                allow: "clipboard-read; clipboard-write; fullscreen",
                            }
                        },
                    }
                }
            }
        }
    }
}
