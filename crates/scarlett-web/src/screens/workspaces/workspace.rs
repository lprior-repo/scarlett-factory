use dioxus::prelude::*;
use serde::Deserialize;

use super::{empty_state, error_state, loading_state};

#[path = "decision_search.rs"]
mod decision_search;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub source: Option<String>,
    pub agent_name: Option<String>,
    pub safety: WorkspaceSafety,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceSafety {
    pub read_only: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceInfo {
    pub is_workspace_configured: bool,
    pub status: Option<String>,
    pub capabilities: WorkspaceCapabilities,
    pub mounts: Vec<WorkspaceMount>,
    pub safety: WorkspaceSafety,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceCapabilities {
    pub has_filesystem: bool,
    pub has_dynamic_filesystem: bool,
    pub has_skills: bool,
    #[serde(rename = "canBM25")]
    pub can_bm25: bool,
    pub can_vector: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceMount {
    pub path: String,
    pub display_name: Option<String>,
    pub provider: Option<String>,
    pub read_only: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceItem {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: Option<u64>,
    pub mount: Option<String>,
}

impl WorkspaceItem {
    pub fn is_dir(&self) -> bool {
        self.kind == "directory" || self.kind == "dir"
    }
}

pub fn workspace_permissions(
    info: &WorkspaceInfo,
    can_edit: bool,
    can_delete: bool,
    can_execute: bool,
) -> WorkspacePermissions {
    let read_only = info.safety.read_only;
    WorkspacePermissions {
        can_write: can_edit && !read_only,
        can_remove: can_delete && !read_only,
        can_search: can_execute,
        can_manage_skills: info.capabilities.has_filesystem
            && info.capabilities.has_skills
            && can_edit
            && !read_only,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspacePermissions {
    pub can_write: bool,
    pub can_remove: bool,
    pub can_search: bool,
    pub can_manage_skills: bool,
}

pub fn normalize_folder_path(path: &str) -> String {
    path.trim()
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .take_while(|part| *part != "..")
        .collect::<Vec<_>>()
        .join("/")
}

pub fn valid_workspace_mutation_path(path: &str) -> bool {
    let normalized = normalize_folder_path(path);
    !normalized.is_empty()
        && path
            .trim()
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .all(|part| part != "..")
}

pub fn joined_path(parent: &str, name: &str) -> String {
    match (parent.is_empty(), name.is_empty()) {
        (_, true) => parent.to_owned(),
        (true, false) => name.to_owned(),
        (false, false) => format!("{parent}/{name}"),
    }
}

pub fn describe_workspace_error(error: &super::ClientError, fallback: &str) -> String {
    let fallback = match error.status {
        Some(401) => "Your session has expired. Sign in again to continue.",
        Some(400) => "The workspace request is invalid.",
        Some(403) => "You don't have permission to access this workspace.",
        Some(404) => "The workspace path was not found.",
        Some(409) => "The workspace path conflicts with existing contents.",
        Some(413) => "The workspace content is too large.",
        _ => fallback,
    };
    error.description(fallback)
}

pub fn mutation_error(error: &super::ClientError) -> String {
    describe_workspace_error(error, "The workspace operation failed.")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspacePage {
    Loading,
    SessionExpired,
    PermissionDenied,
    NotSupported,
    Error(String),
    Empty,
    NotConfigured,
    DynamicFilesystem,
    NoFilesystem,
    Ready,
}

pub fn page_state(result: Option<&Result<Vec<Workspace>, super::ClientError>>) -> WorkspacePage {
    match result {
        None => WorkspacePage::Loading,
        Some(Err(error)) => match error.status {
            Some(401) => WorkspacePage::SessionExpired,
            Some(403) => WorkspacePage::PermissionDenied,
            Some(501) => WorkspacePage::NotSupported,
            _ => WorkspacePage::Error(error.description("Could not load workspace.")),
        },
        Some(Ok(workspaces)) if workspaces.is_empty() => WorkspacePage::Empty,
        Some(Ok(_)) => WorkspacePage::Ready,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileKind {
    Image,
    Video,
    Markdown,
    Json,
    Code,
    Binary,
}

pub fn file_kind(path: &str, mime_type: Option<&str>, content: &str) -> FileKind {
    let extension = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if mime_type.is_some_and(|mime| mime.starts_with("image/"))
        || matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "avif" | "tiff" | "tif"
        )
    {
        FileKind::Image
    } else if matches!(extension.as_str(), "mp4" | "webm" | "mov" | "m4v" | "ogv") {
        FileKind::Video
    } else if content.as_bytes().iter().take(8000).any(|byte| *byte == 0) {
        FileKind::Binary
    } else if matches!(extension.as_str(), "md" | "mdx") {
        FileKind::Markdown
    } else if extension == "json" {
        FileKind::Json
    } else {
        FileKind::Code
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeRow {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
    pub size: Option<u64>,
}

pub fn visible_rows(
    root: &[WorkspaceItem],
    expanded: &std::collections::BTreeSet<String>,
    listings: &std::collections::BTreeMap<String, Vec<WorkspaceItem>>,
) -> Vec<TreeRow> {
    fn append(
        rows: &mut Vec<TreeRow>,
        items: &[WorkspaceItem],
        parent: &str,
        depth: usize,
        expanded: &std::collections::BTreeSet<String>,
        listings: &std::collections::BTreeMap<String, Vec<WorkspaceItem>>,
    ) {
        for item in items {
            let path = joined_path(parent, &item.name);
            let is_dir = item.is_dir();
            let is_expanded = is_dir && expanded.contains(&path);
            rows.push(TreeRow {
                path: path.clone(),
                name: item.name.clone(),
                depth,
                is_dir,
                expanded: is_expanded,
                size: item.size,
            });
            if is_expanded {
                if let Some(children) = listings.get(&path) {
                    append(rows, children, &path, depth + 1, expanded, listings);
                }
            }
        }
    }
    let mut rows = Vec::new();
    append(&mut rows, root, "", 1, expanded, listings);
    rows
}

pub fn move_tree_cursor(
    rows: &[TreeRow],
    current: usize,
    key: &str,
    expanded: &mut std::collections::BTreeSet<String>,
) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let current = current.min(rows.len() - 1);
    match key {
        "ArrowDown" => Some((current + 1).min(rows.len() - 1)),
        "ArrowUp" => Some(current.saturating_sub(1)),
        "Home" => Some(0),
        "End" => Some(rows.len() - 1),
        "ArrowRight" => {
            if rows[current].is_dir && !rows[current].expanded {
                expanded.insert(rows[current].path.clone());
            }
            Some(current)
        }
        "ArrowLeft" => {
            if rows[current].is_dir && rows[current].expanded {
                expanded.remove(&rows[current].path);
                Some(current)
            } else {
                (0..current)
                    .rev()
                    .find(|index| rows[*index].is_dir && rows[*index].depth < rows[current].depth)
            }
        }
        _ => Some(current),
    }
}

#[component]
pub fn WorkspaceScreen(
    registration: super::Registration,
    project_id: String,
    workspace_id: Option<String>,
    file: Option<String>,
) -> Element {
    let api = registration.workspace.clone();
    let mut workspaces = use_resource(move || {
        let api = api.clone();
        async move { api.list().await }
    });
    let state = page_state(workspaces.read().as_ref());
    match state {
        WorkspacePage::Loading => rsx! { {loading_state("Loading workspaces…")} },
        WorkspacePage::SessionExpired => {
            rsx! { {empty_state("Session expired", "Your session has expired. Sign in again to continue.")} }
        }
        WorkspacePage::PermissionDenied => {
            rsx! { {empty_state("Permission denied", "You don't have permission to access workspaces.")} }
        }
        WorkspacePage::NotSupported => {
            rsx! { {empty_state("Workspace Not Supported", "The workspace feature requires a newer version of @agent_api/core. Please upgrade your dependencies to enable workspace functionality.")} }
        }
        WorkspacePage::Error(message) => {
            rsx! { {error_state("Failed to load workspace", &message, Some(move |_| workspaces.restart()))} }
        }
        WorkspacePage::Empty => {
            rsx! { {empty_state("No Workspaces yet", "Create a workspace to browse files written by your agents.")} }
        }
        WorkspacePage::NotConfigured => {
            rsx! { {empty_state("Workspace Not Configured", "This workspace is not configured.")} }
        }
        WorkspacePage::DynamicFilesystem => {
            rsx! { {empty_state("Filesystem resolved per request", "This workspace creates its filesystem when an agent runs, so its files can't be browsed here.")} }
        }
        WorkspacePage::NoFilesystem => {
            rsx! { {empty_state("No filesystem or skills configured", "Add a filesystem or skills to this workspace to browse its files here.")} }
        }
        WorkspacePage::Ready => rsx! {
            WorkspaceBrowser {
                registration: registration.clone(),
                project_id,
                workspaces: workspaces.read().as_ref().and_then(|result| result.as_ref().ok()).cloned().unwrap_or_default(),
                workspace_id,
                file,
            }
        },
    }
}

#[component]
fn WorkspaceBrowser(
    registration: super::Registration,
    project_id: String,
    workspaces: Vec<Workspace>,
    workspace_id: Option<String>,
    file: Option<String>,
) -> Element {
    let mut selected_id = use_signal(|| {
        workspace_id
            .clone()
            .or_else(|| workspaces.first().map(|workspace| workspace.id.clone()))
            .unwrap_or_default()
    });
    let mut selected_file = use_signal(|| file.clone());
    let navigator = use_navigator();
    let reactive_workspace = workspace_id.clone();
    let reactive_file = file.clone();
    use_effect(use_reactive!(|reactive_workspace, reactive_file| {
        if let Some(id) = reactive_workspace {
            if *selected_id.peek() != id {
                selected_id.set(id);
            }
        }
        if *selected_file.peek() != reactive_file {
            selected_file.set(reactive_file);
        }
    }));
    let api = registration.workspace.clone();
    let mut info_resource = use_resource(move || {
        let api = api.clone();
        let id = selected_id.read().clone();
        async move { api.info(&id).await }
    });
    let info = info_resource
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned();
    let mut search_open = use_signal(|| false);
    let mut decision_open = use_signal(|| false);
    let mut folder_dialog = use_signal(|| None::<Option<String>>);
    let mut add_skill_open = use_signal(|| false);
    let mut revision = use_signal(|| 0_u64);
    let active_id = selected_id.read().clone();
    let mut tree_revision = revision;
    let Some(info) = info else {
        return match &*info_resource.read() {
            None => rsx! { {loading_state("Loading workspace…")} },
            Some(Err(error)) => {
                rsx! { {error_state("Failed to load workspace", &describe_workspace_error(error, "Could not load workspace."), Some(move |_| info_resource.restart()))} }
            }
            Some(Ok(_)) => {
                rsx! { {empty_state("Workspace Not Configured", "This workspace is not configured.")} }
            }
        };
    };
    if !info.is_workspace_configured {
        return rsx! { {empty_state("Workspace Not Configured", "This workspace is not configured.")} };
    }
    if info.capabilities.has_dynamic_filesystem {
        return rsx! { {empty_state("Filesystem resolved per request", "This workspace creates its filesystem when an agent runs, so its files can't be browsed here.")} };
    }
    if !info.capabilities.has_filesystem && !info.capabilities.has_skills {
        return rsx! { {empty_state("No filesystem or skills configured", "Add a filesystem or skills to this workspace to browse its files here.")} };
    }
    let permissions = workspace_permissions(&info, true, true, true);
    let open_project_id = project_id.clone();
    let open_workspace_id = active_id.clone();
    let skill_project_id = project_id.clone();
    let decision_project = project_id.clone();
    let can_investigate = permissions.can_search && info.capabilities.has_filesystem;
    let open_file = EventHandler::new(move |path: String| {
        decision_open.set(false);
        selected_file.set(Some(path.clone()));
        navigator.push(super::routes::workspace_path(
            &open_project_id,
            Some(&open_workspace_id),
            Some(&path),
        ));
    });
    rsx! {
        div { class: "flex min-h-0 flex-1 flex-col gap-4",
            div { class: "flex flex-wrap items-center gap-3",
                label { class: "text-sm", r#for: "workspace-select", "Workspace" }
                select {
                    id: "workspace-select",
                    aria_label: "Workspace",
                    class: "w-full rounded border border-line bg-panel px-3 py-2 sm:w-auto",
                    value: selected_id.read().clone(),
                    onchange: move |event| {
                        let id = event.value();
                        selected_id.set(id.clone());
                        selected_file.set(None);
                        navigator.push(super::routes::workspace_path(&project_id, Some(&id), None));
                    },
                    for workspace in &workspaces {
                        option { key: "{workspace.id}", value: workspace.id.clone(), selected: workspace.id == *selected_id.read(),
                            "{workspace.name}"
                            " — "
                            {workspace.agent_name.as_ref().map(|name| format!("Agent: {name}")).unwrap_or_else(|| "Global workspace".to_owned())}
                        }
                    }
                }
                if info.safety.read_only { span { class: "rounded bg-overlay px-2 py-1 text-xs", "Read-only" } }
                if can_investigate {
                    button { r#type: "button", class: "inline-flex items-center gap-2 rounded border border-line px-3 py-2 text-sm",
                        aria_pressed: if *decision_open.read() { "true" } else { "false" },
                        onclick: move |_| decision_open.toggle(),
                        {crate::ui::Icon::Search.draw()} "Code search"
                    }
                }
            }
            div { class: "grid min-h-0 flex-1 grid-cols-1 gap-4 lg:grid-cols-[minmax(200px,1fr)_2fr]",
                aside { class: "min-w-0 overflow-auto rounded-md border border-line",
                    div { class: "flex items-center justify-between border-b border-line p-3",
                        h2 { class: "text-sm font-medium", "Files" }
                        div { class: "flex gap-1",
                            if permissions.can_search { button { r#type: "button", aria_label: "Search files and skills", aria_pressed: if *search_open.read() { "true" } else { "false" }, class: "rounded border px-2 py-1 text-xs", onclick: move |_| search_open.toggle(), "Search files and skills" } }
                            if permissions.can_write { button { r#type: "button", aria_label: "New folder", class: "rounded border px-2 py-1 text-xs", onclick: move |_| folder_dialog.set(Some(None)), "New folder" } }
                            if permissions.can_manage_skills { button { r#type: "button", aria_label: "Add skill", class: "rounded border px-2 py-1 text-xs", onclick: move |_| add_skill_open.set(true), "Add skill" } }
                            if permissions.can_manage_skills { super::workspace_actions::UpdateSkillsButton { registration: registration.clone(), workspace_id: active_id.clone(), onupdated: EventHandler::new(move |_| *revision.write() += 1) } }
                        }
                    }
                    if *search_open.read() {
                        super::workspace_actions::WorkspaceSearch {
                            registration: registration.clone(),
                            workspace_id: active_id.clone(),
                            onopen: EventHandler::new(move |path: String| {
                                open_file.call(path);
                                search_open.set(false);
                            }),
                            onclose: EventHandler::new(move |_| search_open.set(false)),
                        }
                    }
                    if info.capabilities.has_skills {
                        WorkspaceSkillLinks {
                            key: "{active_id}/{revision}",
                            registration: registration.clone(), workspace_id: active_id.clone(), project_id: skill_project_id,
                        }
                    }
                    WorkspaceTree {
                        key: "{active_id}/{revision}",
                        registration: registration.clone(),
                        workspace_id: active_id.clone(),
                        selected_file: selected_file.read().clone(),
                        onopen: open_file,
                        onrevision: EventHandler::new(move |_| *tree_revision.write() += 1),
                        can_remove: permissions.can_remove,
                        can_write: permissions.can_write,
                    }
                }
                main { class: "min-w-0 overflow-auto rounded-md border border-line",
                    if can_investigate && *decision_open.read() {
                        decision_search::DecisionSearch {
                            key: "{decision_project}/{active_id}",
                            project: decision_project.clone(), workspace: active_id.clone(), onopen: open_file,
                        }
                    } else if let Some(file) = selected_file.read().clone() {
                        WorkspaceFilePreview { registration: registration.clone(), workspace_id: selected_id.read().clone(), path: file }
                    } else {
                        {empty_state("No file selected", "Select a file from the workspace tree to preview its contents.")}
                    }
                }
            }
            if let Some(parent) = folder_dialog.read().clone() {
                super::workspace_actions::NewFolderDialog {
                    registration: registration.clone(),
                    workspace_id: active_id.clone(),
                    parent,
                    onclose: EventHandler::new(move |_| folder_dialog.set(None)),
                    oncreated: EventHandler::new(move |_| *revision.write() += 1),
                }
            }
            if *add_skill_open.read() {
                super::workspace_actions::AddSkillDialog {
                    registration: registration.clone(),
                    workspace_id: active_id.clone(),
                    onclose: EventHandler::new(move |_| add_skill_open.set(false)),
                    oninstalled: EventHandler::new(move |_| *revision.write() += 1),
                }
            }
        }
    }
}

#[component]
fn WorkspaceSkillLinks(registration: super::Registration, workspace_id: String, project_id: String) -> Element {
    let request_workspace = workspace_id.clone();
    let skills = use_resource(move || {
        let api = registration.workspace.clone();
        let workspace_id = request_workspace.clone();
        async move { api.skills(&workspace_id).await }
    });
    let loaded = skills.read();
    let Some(Ok(skills)) = &*loaded else { return rsx! {} };
    if !skills.is_skills_configured || skills.skills.is_empty() {
        return rsx! {};
    }
    rsx! {
        nav { class: "factory-context-links", aria_label: "Installed workspace skills",
            for skill in skills.skills.iter().filter(|skill| !skill.name.is_empty()) {
                Link {
                    key: "{skill.path}/{skill.name}",
                    to: crate::Route::WorkspaceSkill {
                        workspace_id: workspace_id.clone(), skill_name: skill.name.clone(),
                        project: Some(project_id.clone()), path: (!skill.path.is_empty()).then(|| skill.path.clone()),
                    },
                    "{skill.name}"
                }
            }
        }
    }
}

#[component]
fn WorkspaceTree(
    registration: super::Registration,
    workspace_id: String,
    selected_file: Option<String>,
    onopen: EventHandler<String>,
    onrevision: EventHandler<()>,
    can_remove: bool,
    can_write: bool,
) -> Element {
    let mut expanded = use_signal(std::collections::BTreeSet::<String>::new);
    let mut cursor = use_signal(|| 0_usize);
    let mut listings = use_signal(std::collections::BTreeMap::<String, Vec<WorkspaceItem>>::new);
    let mut selected = use_signal(|| selected_file);
    let mut listing_errors = use_signal(std::collections::BTreeMap::<String, String>::new);
    let mut folder_dialog = use_signal(|| None::<String>);
    let mut delete_target = use_signal(|| None::<(String, String, bool)>);
    let open_file = onopen;
    let api = registration.workspace.clone();
    let id = workspace_id.clone();
    let root = use_resource(move || {
        let api = api.clone();
        let id = id.clone();
        async move { api.directory(&id, "").await }
    });
    let root_items = root
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let rows = visible_rows(&root_items, &expanded.read(), &listings.read());
    let key_rows = rows.clone();
    let fetch_api = registration.workspace.clone();
    let fetch_id = workspace_id.clone();
    let fetch_directory = std::rc::Rc::new(move |path: String| {
        let api = fetch_api.clone();
        let id = fetch_id.clone();
        let mut listings = listings;
        let mut listing_errors = listing_errors;
        spawn(async move {
            match api.directory(&id, &path).await {
                Ok(items) => {
                    listings.write().insert(path.clone(), items);
                    listing_errors.write().remove(&path);
                }
                Err(error) => {
                    listing_errors.write().insert(
                        path,
                        describe_workspace_error(&error, "Could not load folder."),
                    );
                }
            }
        });
    });
    rsx! {
        div {
            role: "tree",
            aria_label: "Workspace files",
            tabindex: 0,
            class: "min-h-32 p-2 outline-none focus-visible:outline focus-visible:outline-2",
            onkeydown: move |event| {
                let key = event.key().to_string();
                if key == "Enter" || key == " " {
                    if let Some(row) = key_rows.get(cursor.read().min(key_rows.len().saturating_sub(1))) {
                        if row.is_dir {
                            toggle_directory(row, &mut expanded, &mut listings, &*fetch_directory);
                        } else {
                            open_file.call(row.path.clone());
                        }
                    }
                    return;
                }
                let was_expanded = key_rows
                    .get(*cursor.read())
                    .is_some_and(|row| row.is_dir && row.expanded);
                let next = move_tree_cursor(&key_rows, *cursor.read(), &key, &mut expanded.write());
                if let Some(next) = next {
                    cursor.set(next);
                    let row = &key_rows[next];
                    if key == "ArrowRight" && row.is_dir && !was_expanded {
                        fetch_directory(row.path.clone());
                    }
                }
            },
            match &*root.read() {
                None => rsx! { {loading_state("Loading files…")} },
                Some(Err(error)) => rsx! { p { role: "alert", class: "p-3 text-sm text-coral", "{describe_workspace_error(error, \"Could not load files.\")}" } },
                Some(Ok(items)) if items.is_empty() => rsx! { {empty_state("This workspace is empty", "Files written by your agents will show up here.")} },
                Some(Ok(_)) => rsx! {
                    for (index, row) in rows.into_iter().enumerate() {
                        WorkspaceTreeRow {
                            key: "{row.path}",
                            selected: selected.read().as_deref() == Some(row.path.as_str()),
                            listing_error: listing_errors.read().get(&row.path).cloned(),
                            row,
                            index,
                            focused: index == *cursor.read(),
                            cursor,
                            expanded,
                            selected_file: selected,
                            onopen: open_file,
                            onexpand: EventHandler::new({
                                let fetch_directory = fetch_directory.clone();
                                move |path| fetch_directory(path)
                            }),
                            listings_signal: listings,
                            onnewfolder: EventHandler::new(move |path| folder_dialog.set(Some(path))),
                            ondelete: EventHandler::new(move |target| delete_target.set(Some(target))),
                            can_write,
                            can_remove,
                        }
                    }
                },
            }
            if let Some(parent) = folder_dialog.read().clone() {
                super::workspace_actions::NewFolderDialog {
                    registration: registration.clone(),
                    workspace_id: workspace_id.clone(),
                    parent: Some(parent),
                    onclose: EventHandler::new(move |_| folder_dialog.set(None)),
                    oncreated: EventHandler::new(move |_| onrevision.call(())),
                }
            }
            if let Some((path, name, is_dir)) = delete_target.read().clone() {
                super::workspace_actions::DeleteDialog {
                    registration: registration.clone(),
                    workspace_id: workspace_id.clone(),
                    path,
                    name,
                    is_dir,
                    onclose: EventHandler::new(move |_| delete_target.set(None)),
                    ondeleted: EventHandler::new(move |_| onrevision.call(())),
                }
            }
        }
    }
}

fn toggle_directory(
    row: &TreeRow,
    expanded: &mut Signal<std::collections::BTreeSet<String>>,
    listings: &mut Signal<std::collections::BTreeMap<String, Vec<WorkspaceItem>>>,
    fetch_directory: &impl Fn(String),
) {
    let path = row.path.clone();
    if expanded.write().remove(&path) {
        listings.write().remove(&path);
    } else {
        expanded.write().insert(path.clone());
        fetch_directory(path);
    }
}

#[component]
fn WorkspaceTreeRow(
    row: TreeRow,
    mut listings_signal: Signal<std::collections::BTreeMap<String, Vec<WorkspaceItem>>>,
    index: usize,
    focused: bool,
    selected: bool,
    mut cursor: Signal<usize>,
    mut expanded: Signal<std::collections::BTreeSet<String>>,
    mut selected_file: Signal<Option<String>>,
    onopen: EventHandler<String>,
    onexpand: EventHandler<String>,
    onnewfolder: EventHandler<String>,
    ondelete: EventHandler<(String, String, bool)>,
    listing_error: Option<String>,
    can_write: bool,
    can_remove: bool,
) -> Element {
    let action_path = row.path.clone();
    let action_is_dir = row.is_dir;
    let expand_path = row.path.clone();
    rsx! {
        div {
            role: "treeitem",
            aria_level: row.depth,
            aria_selected: selected,
            aria_expanded: row.is_dir.then_some(row.expanded),
            tabindex: if focused { 0 } else { -1 },
            class: "flex items-center gap-2 rounded px-2 py-1 text-sm hover:bg-overlay focus:bg-overlay",
            style: "padding-left: {row.depth * 12}px",
            onclick: move |_| {
                cursor.set(index);
                if action_is_dir {
                    if expanded.write().remove(&action_path) {
                        listings_signal.write().remove(&action_path);
                    } else {
                        expanded.write().insert(action_path.clone());
                        onexpand.call(action_path.clone());
                    }
                } else {
                    selected_file.set(Some(action_path.clone()));
                    onopen.call(action_path.clone());
                }
            },
            span { class: "min-w-0 flex-1 truncate", "{row.name}" if row.is_dir { "/" } }
            if let Some(size) = row.size { span { class: "text-xs text-fg-3", "{format_file_size(size)}" } }
            if can_write && row.is_dir { button { r#type: "button", aria_label: "New folder in {row.name}", class: "text-xs opacity-60 focus:opacity-100 hover:opacity-100", onclick: {
                let path = expand_path.clone();
                move |event| { event.stop_propagation(); onnewfolder.call(path.clone()); }
            }, "New folder" } }
            if can_remove { button { r#type: "button", aria_label: "Delete {row.name}", class: "text-xs text-coral opacity-60 focus:opacity-100 hover:opacity-100", onclick: {
                let path = expand_path.clone();
                let name = row.name.clone();
                let is_dir = row.is_dir;
                move |event| { event.stop_propagation(); ondelete.call((path.clone(), name.clone(), is_dir)); }
            }, "Delete" } }
        }
        if let Some(message) = listing_error { p { role: "alert", class: "px-2 text-xs text-coral", "{message}" } }
    }
}

#[component]
fn WorkspaceFilePreview(
    registration: super::Registration,
    workspace_id: String,
    path: String,
) -> Element {
    let api = registration.workspace.clone();
    let id = workspace_id.clone();
    let file_path = path.clone();
    let file = use_resource(move || {
        let api = api.clone();
        let id = id.clone();
        let path = file_path.clone();
        let media = file_kind(&path, None, "");
        let encoding = matches!(media, FileKind::Image | FileKind::Video).then_some("base64");
        async move { api.read(&id, &path, encoding).await }
    });
    rsx! {
        div { class: "flex min-h-0 flex-col",
            header { class: "border-b border-line p-3 font-mono text-xs", "{path}" }
            match &*file.read() {
                None => rsx! { {loading_state("Loading file…")} },
                Some(Err(error)) => rsx! { p { role: "alert", class: "p-3 text-sm text-coral", "{describe_workspace_error(error, \"Could not load file.\")}" } },
                Some(Ok(file)) => {
                    let kind = file_kind(&file.path, file.mime_type.as_deref(), &file.content);
                    let mime = file.mime_type.clone().unwrap_or_else(|| "image/png".to_owned());
                    let image_src = format!("data:{mime};base64,{}", file.content);
                    let video_src = format!("data:video/mp4;base64,{}", file.content);
                    rsx! {
                        match kind {
                            FileKind::Binary => rsx! { {empty_state("No preview available", "This file isn’t text, so it can’t be shown here.")} },
                            FileKind::Image => rsx! { img { class: "max-w-full", src: image_src, alt: file.path.clone() } },
                            FileKind::Video => rsx! { video { class: "max-w-full", controls: true, src: video_src } },
                            FileKind::Markdown | FileKind::Json | FileKind::Code => rsx! { pre { class: "overflow-auto p-4 text-sm", code { "{file.content}" } } },
                        }
                    }
                },
            }
        }
    }
}
