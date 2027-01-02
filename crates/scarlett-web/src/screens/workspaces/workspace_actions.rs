use dioxus::prelude::*;

use super::api::{WorkspaceSearchHit, merge_search_hits};
use super::skills::{
    REGISTRY_PAGE_SIZE, RegistrySkill, SkillInstallResult, format_installs, installed_skill_id, is_installed,
    parse_skill_source, searches_registry, skill_directory_name, skill_repository, update_summary,
};
use super::workspace::{mutation_error, normalize_folder_path, valid_workspace_mutation_path};
use super::{ClientError, Registration, empty_state, loading_state};

fn registry_source_error(top_source: &str, skill_name: Option<&str>) -> Option<String> {
    if parse_skill_source(top_source, skill_name).is_none() {
        Some(format!("Invalid skills.sh source: {top_source}"))
    } else {
        None
    }
}

fn joined_path(parent: &str, name: &str) -> String {
    let parent = normalize_folder_path(parent);
    let name = normalize_folder_path(name);
    match (parent.is_empty(), name.is_empty()) {
        (_, true) => parent,
        (true, false) => name,
        (false, false) => format!("{parent}/{name}"),
    }
}

#[component]
pub fn NewFolderDialog(
    registration: Registration,
    workspace_id: String,
    parent: Option<String>,
    onclose: EventHandler<()>,
    oncreated: EventHandler<String>,
) -> Element {
    let mut path = use_signal(String::new);
    let mut pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let normalized = normalize_folder_path(&path.read());
    let destination = joined_path(parent.as_deref().unwrap_or_default(), &normalized);
    let valid = !destination.is_empty()
        && parent
            .as_deref()
            .is_none_or(|parent| parent.is_empty() || valid_workspace_mutation_path(parent))
        && (path.read().trim().is_empty() || valid_workspace_mutation_path(&path.read()));
    rsx! {
        div { class: "fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4", role: "presentation",
            section { role: "dialog", aria_modal: "true", aria_labelledby: "new-folder-title", class: "w-full max-w-md rounded-md border border-line bg-panel p-5",
                h2 { id: "new-folder-title", class: "text-lg font-medium", "New folder" }
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        if !valid || *pending.peek() {
                            return;
                        }
                        pending.set(true);
                        failure.set(None);
                        let api = registration.workspace.clone();
                        let id = workspace_id.clone();
                        let path = destination.clone();
                        spawn(async move {
                            match api.mkdir(&id, &path).await {
                                Ok(()) => {
                                    pending.set(false);
                                    oncreated.call(path);
                                    onclose.call(());
                                }
                                Err(error) => {
                                    pending.set(false);
                                    failure.set(Some(format!("Failed to create {path}: {}", mutation_error(&error))));
                                }
                            }
                        });
                    },
                    label { class: "mt-4 block text-sm", r#for: "new-folder-path", "Folder path" }
                    input {
                        id: "new-folder-path",
                        aria_label: "Folder path",
                        class: "mt-1 w-full rounded border border-line bg-background px-3 py-2",
                        placeholder: "docs/guides",
                        autofocus: true,
                        value: path.read().clone(),
                        oninput: move |event| path.set(event.value()),
                    }
                    if destination != normalized && !parent.as_deref().unwrap_or_default().is_empty() {
                        p { class: "mt-2 font-mono text-xs", "Creates {destination}" }
                    }
                    if !valid && !path.read().trim().is_empty() {
                        p { role: "alert", class: "mt-3 text-sm text-coral", "Enter a relative folder path without parent traversal." }
                    }
                    if let Some(message) = failure.read().as_ref() {
                        p { role: "alert", class: "mt-3 text-sm text-coral", "{message}" }
                    }
                    div { class: "mt-5 flex justify-end gap-2",
                        button { r#type: "button", class: "rounded border px-3 py-2 text-sm", disabled: *pending.read(), onclick: move |_| onclose.call(()), "Cancel" }
                        button { r#type: "submit", class: "rounded border px-3 py-2 text-sm", disabled: !valid || *pending.read(), "Create" }
                    }
                }
            }
        }
    }
}

#[component]
pub fn DeleteDialog(
    registration: Registration,
    workspace_id: String,
    path: String,
    name: String,
    is_dir: bool,
    onclose: EventHandler<()>,
    ondeleted: EventHandler<String>,
) -> Element {
    let mut pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let normalized = normalize_folder_path(&path);
    let valid = valid_workspace_mutation_path(&path);
    rsx! {
        div { class: "fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4",
            section { role: "alertdialog", aria_modal: "true", aria_labelledby: "delete-title", class: "w-full max-w-md rounded-md border border-line bg-panel p-5",
                h2 { id: "delete-title", class: "text-lg font-medium", if is_dir { "Delete folder?" } else { "Delete file?" } }
                p { class: "mt-3 text-sm",
                    if is_dir {
                        "This permanently deletes the folder \"{name}\" and everything inside it. This action cannot be undone."
                    } else {
                        "This permanently deletes \"{name}\". This action cannot be undone."
                    }
                }
                if let Some(message) = failure.read().as_ref() {
                    p { role: "alert", class: "mt-3 text-sm text-coral", "{message}" }
                }
                if !valid {
                    p { role: "alert", class: "mt-3 text-sm text-coral", "This path is outside the workspace and cannot be deleted." }
                }
                div { class: "mt-5 flex justify-end gap-2",
                    button { r#type: "button", class: "rounded border px-3 py-2 text-sm", disabled: *pending.read(), onclick: move |_| onclose.call(()), "Cancel" }
                    button {
                        r#type: "button",
                        aria_label: "Confirm delete",
                        class: "rounded border border-coral px-3 py-2 text-sm text-coral",
                        disabled: *pending.read() || !valid,
                        onclick: move |_| {
                            if *pending.peek() || !valid { return; }
                            pending.set(true);
                            failure.set(None);
                            let api = registration.workspace.clone();
                            let id = workspace_id.clone();
                            let path = normalized.clone();
                            spawn(async move {
                                let result = match skill_directory_name(&path) {
                                    Some(skill) if is_dir => api.skills_sh_remove(&id, skill).await.map(|_| ()),
                                    _ => api.delete(&id, &path).await,
                                };
                                match result {
                                    Ok(()) => {
                                        pending.set(false);
                                        ondeleted.call(path);
                                        onclose.call(());
                                    }
                                    Err(error) => {
                                        pending.set(false);
                                        failure.set(Some(format!("Failed to delete {path}: {}", mutation_error(&error))));
                                    }
                                }
                            });
                        },
                        "Delete"
                    }
                }
            }
        }
    }
}

#[derive(Clone, Default)]
struct SearchOutcome {
    hits: Vec<WorkspaceSearchHit>,
    warning: Option<String>,
}

async fn search_workspace(
    registration: Registration,
    workspace_id: String,
    query: String,
) -> Result<SearchOutcome, ClientError> {
    let api = registration.workspace;
    let files = api.search(&workspace_id, &query);
    let skills = api.search_skills(&workspace_id, &query);
    let (files, skills) = futures::future::join(files, skills).await;
    match (files, skills) {
        (Ok(files), Ok(skills)) => Ok(SearchOutcome {
            hits: merge_search_hits(files, skills),
            warning: None,
        }),
        (Ok(files), Err(error)) => Ok(SearchOutcome {
            hits: merge_search_hits(files, Vec::new()),
            warning: Some(format!("Skill search failed. {error}")),
        }),
        (Err(error), Ok(skills)) => Ok(SearchOutcome {
            hits: merge_search_hits(Vec::new(), skills),
            warning: Some(format!("File search failed. {error}")),
        }),
        (Err(error), Err(_)) => Err(error),
    }
}

#[component]
pub fn WorkspaceSearch(
    registration: Registration,
    workspace_id: String,
    onopen: EventHandler<String>,
    onclose: EventHandler<()>,
) -> Element {
    let mut query = use_signal(String::new);
    let id = workspace_id.clone();
    let results = use_resource(move || {
        let query = query.read().trim().to_owned();
        let id = id.clone();
        let registration = registration.clone();
        async move {
            if query.is_empty() {
                Ok(SearchOutcome::default())
            } else {
                search_workspace(registration, id, query).await
            }
        }
    });
    let loaded_results = results.read().clone();
    rsx! {
        div { class: "border-b border-line p-3",
            div { class: "flex gap-2",
                input {
                    r#type: "search",
                    aria_label: "Search query",
                    placeholder: "Search files and skills",
                    autofocus: true,
                    class: "min-w-0 flex-1 rounded border border-line bg-background px-2 py-1 text-sm",
                    value: query.read().clone(),
                    oninput: move |event| query.set(event.value()),
                    onkeydown: move |event| if event.key().to_string() == "Escape" { onclose.call(()); },
                }
                button { r#type: "button", aria_label: "Close search", class: "rounded border px-2 py-1 text-xs", onclick: move |_| onclose.call(()), "Close" }
            }
            if query.read().trim().is_empty() {
                {empty_state("Search files and skills", "Type to find matching content.")}
            } else {
                if let Some(Ok(outcome)) = loaded_results.as_ref() {
                    if let Some(warning) = &outcome.warning {
                        p { role: "status", class: "p-2 text-sm text-coral", "{warning}" }
                    }
                }
                match loaded_results.clone() {
                    None => rsx! { {loading_state("Searching…")} },
                    Some(Err(error)) => rsx! { p { role: "alert", class: "p-2 text-sm text-coral", "Search failed. {error}" } },
                    Some(Ok(outcome)) if outcome.hits.is_empty() => rsx! { {empty_state("No results", "Try a different search.")} },
                    Some(Ok(outcome)) => rsx! {
                        ul { aria_label: "Search results", class: "mt-2",
                            for hit in &outcome.hits {
                                li { key: "{hit.path}",
                                    button {
                                        r#type: "button",
                                        title: hit.path.clone(),
                                        class: "w-full truncate rounded px-2 py-1 text-left text-sm hover:bg-overlay",
                                        onclick: {
                                            let path = hit.path.clone();
                                            move |_| onopen.call(path.clone())
                                        },
                                        "{hit.label}"
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}

#[component]
pub fn AddSkillDialog(
    registration: Registration,
    workspace_id: String,
    onclose: EventHandler<()>,
    oninstalled: EventHandler<()>,
) -> Element {
    let mut query = use_signal(String::new);
    let mut selected = use_signal(|| None::<RegistrySkill>);
    let mut pending = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let mut revision = use_signal(|| 0_u64);
    let registry_registration = registration.clone();
    let registry_id = workspace_id.clone();
    let registry = use_resource(move || {
        revision.read();
        let query = query.read().trim().to_owned();
        let api = registry_registration.workspace.clone();
        let id = registry_id.clone();
        async move {
            if searches_registry(&query) {
                api.skills_sh_search(&id, &query, REGISTRY_PAGE_SIZE).await
            } else {
                api.skills_sh_popular(&id, REGISTRY_PAGE_SIZE, 0).await
            }
        }
    });
    let installed_registration = registration.clone();
    let installed_id = workspace_id.clone();
    let installed = use_resource(move || {
        revision.read();
        let api = installed_registration.workspace.clone();
        let id = installed_id.clone();
        async move { api.skills(&id).await }
    });
    let preview_registration = registration.clone();
    let preview_id = workspace_id.clone();
    let preview = use_resource(move || {
        let skill = selected.read().clone();
        let api = preview_registration.workspace.clone();
        let id = preview_id.clone();
        async move {
            let Some(skill) = skill else { return Ok(None) };
            preview_registry_skill(api, id, skill).await
        }
    });
    let installed_items = installed
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|skills| skills.skills.clone())
        .unwrap_or_default();
    let loaded_registry = registry.read().clone();
    let loaded_preview = preview.read().clone();
    rsx! {
        div { class: "fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4",
            section { role: "dialog", aria_modal: "true", aria_labelledby: "add-skill-title", class: "flex h-[80vh] w-full max-w-5xl flex-col rounded-md border border-line bg-panel p-5",
                div { class: "flex items-center justify-between gap-3",
                    div {
                        h2 { id: "add-skill-title", class: "text-lg font-medium", "Add Skill" }
                        p { class: "text-sm text-fg-3", "Search and install skills from the community registry" }
                    }
                    button { r#type: "button", aria_label: "Close add skill", class: "rounded border px-3 py-2 text-sm", onclick: move |_| onclose.call(()), "Close" }
                }
                label { class: "mt-4 block text-sm", r#for: "skill-search", "Search skills" }
                input {
                    id: "skill-search",
                    r#type: "search",
                    placeholder: "Search skills",
                    class: "mt-1 rounded border border-line bg-background px-3 py-2",
                    value: query.read().clone(),
                    oninput: move |event| query.set(event.value()),
                }
                div { class: "mt-4 grid min-h-0 flex-1 grid-cols-1 gap-4 md:grid-cols-2",
                    div { class: "min-h-0 overflow-auto",
                        h3 { class: "font-medium", if searches_registry(&query.read()) { "Search Results" } else { "Popular Skills" } }
                        match loaded_registry.clone() {
                            None => rsx! { {loading_state("Loading skills…")} },
                            Some(Err(error)) => rsx! { p { role: "alert", class: "p-3 text-sm text-coral", "Could not load skills: {error}" } },
                            Some(Ok(registry)) if registry.skills.is_empty() => rsx! { {empty_state("No skills found", "Try another search.")} },
                            Some(Ok(registry)) => rsx! {
                                ul { class: "mt-2",
                                    for skill in registry.skills.clone() {
                                        li { key: "{skill.id}", class: "border-b border-line py-2",
                                            div { class: "flex items-center gap-2",
                                                button { r#type: "button", class: "min-w-0 flex-1 text-left", onclick: {
                                                    let chosen = skill.clone();
                                                    move |_| selected.set(Some(chosen.clone()))
                                                }, "{skill.name}" }
                                                span { class: "text-xs text-fg-3", "{format_installs(skill.installs)} installs" }
                                                if is_installed(&skill, &installed_items) { span { class: "rounded bg-overlay px-2 py-1 text-xs", "Installed" } }
                                            }
                                            if let Some(error) = registry_source_error(&skill.top_source, Some(&skill.name)) {
                                                p { role: "alert", class: "mt-2 text-xs text-coral", "{error}" }
                                            }
                                            button {
                                                    r#type: "button",
                                                    class: "mt-2 rounded border px-2 py-1 text-xs",
                                                    disabled: *pending.read()
                                                        || is_installed(&skill, &installed_items)
                                                        || registry_source_error(&skill.top_source, Some(&skill.name)).is_some(),
                                                    onclick: {
                                                        let workspace = registration.workspace.clone();
                                                        let workspace_id = workspace_id.clone();
                                                        let chosen = skill.clone();
                                                        move |_| {
                                                        if *pending.peek() { return; }
                                                        pending.set(true);
                                                        notice.set(None);
                                                        let api = workspace.clone();
                                                        let id = workspace_id.clone();
                                                        let requested_name = chosen.name.clone();
                                                        let skill = chosen.clone();
                                                        spawn(async move {
                                                            match install_registry_skill(api, id, skill).await {
                                                                Ok(result) if result.success => {
                                                                    pending.set(false);
                                                                    notice.set(Some(format!("Installed {requested_name}.")));
                                                                    *revision.write() += 1;
                                                                    oninstalled.call(());
                                                                }
                                                                Ok(_) => {
                                                                    pending.set(false);
                                                                    notice.set(Some(format!("Could not install {requested_name}.")));
                                                                }
                                                                Err(error) => {
                                                                    pending.set(false);
                                                                    notice.set(Some(format!("Failed to install {requested_name}: {}", mutation_error(&error))));
                                                                }
                                                            }
                                                        });
                                                        }
                                                    },
                                                    "Install"
                                            }
                                        }
                                    }
                                }
                            },
                        }
                    }
                    div { class: "min-h-0 overflow-auto border-line md:border-l md:pl-4",
                        h3 { class: "font-medium", "Preview" }
                        match &loaded_preview {
                            _ if selected.peek().is_none() => rsx! { {empty_state("Select a skill", "Choose a skill to preview its instructions.")} },
                            None => rsx! { {loading_state("Loading preview…")} },
                            Some(Err(error)) => rsx! { p { role: "alert", class: "text-sm text-coral", "{error}" } },
                            Some(Ok(Some(content))) => rsx! { pre { class: "mt-2 whitespace-pre-wrap text-sm", "{content}" } },
                            Some(Ok(None)) => rsx! {},
                        }
                    }
                }
                if let Some(message) = notice.read().as_ref() {
                    output { role: "status", class: "mt-3 text-sm", "{message}" }
                }
            }
        }
    }
}

#[component]
pub fn UpdateSkillsButton(
    registration: Registration,
    workspace_id: String,
    onupdated: EventHandler<()>,
) -> Element {
    let mut pending = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    rsx! {
        div { class: "flex items-center gap-2",
            button {
                r#type: "button",
                aria_label: "Update skills",
                class: "rounded border px-2 py-1 text-xs",
                disabled: *pending.read(),
                onclick: move |_| {
                    if *pending.peek() { return; }
                    pending.set(true);
                    notice.set(None);
                    let api = registration.workspace.clone();
                    let id = workspace_id.clone();
                    spawn(async move {
                        match api.skills_sh_update(&id, None).await {
                            Ok(updates) => {
                                let (succeeded, failed) = update_summary(&updates);
                                pending.set(false);
                                notice.set(Some(if failed.is_empty() {
                                    format!("{succeeded} skill(s) updated")
                                } else {
                                    format!("Updated {succeeded} skill(s); failed to update {}", failed.join(", "))
                                }));
                                onupdated.call(());
                            }
                            Err(error) => {
                                pending.set(false);
                                notice.set(Some(format!("Failed to update skills: {}", mutation_error(&error))));
                            }
                        }
                    });
                },
                "Update skills"
            }
            if let Some(message) = notice.read().as_ref() { output { role: "status", class: "text-xs", "{message}" } }
        }
    }
}

pub async fn install_registry_skill(
    api: std::sync::Arc<dyn crate::screens::workspaces::api::WorkspaceApi>,
    id: String,
    skill: RegistrySkill,
) -> Result<SkillInstallResult, ClientError> {
    let Some((owner, repo, skill_name)) = preview_source(&skill.top_source, &skill.name) else {
        return Err(ClientError::transport(
            registry_source_error(&skill.top_source, Some(&skill.name))
                .unwrap_or_else(|| "Invalid skills.sh source.".to_owned()),
        ));
    };
    api.skills_sh_install(&id, &owner, &repo, &skill_name).await
}

pub async fn preview_registry_skill(
    api: std::sync::Arc<dyn crate::screens::workspaces::api::WorkspaceApi>,
    id: String,
    skill: RegistrySkill,
) -> Result<Option<String>, ClientError> {
    let Some((owner, repo, skill_name)) = preview_source(&skill.top_source, &skill.name) else {
        return Err(ClientError::transport(
            registry_source_error(&skill.top_source, Some(&skill.name))
                .unwrap_or_else(|| "Invalid skills.sh source.".to_owned()),
        ));
    };
    api.skills_sh_preview(&id, &owner, &repo, &skill_name)
        .await
        .map(Some)
}

pub fn preview_source(top_source: &str, skill_name: &str) -> Option<(String, String, String)> {
    parse_skill_source(top_source, Some(skill_name))
        .map(|source| (source.owner, source.repo, source.skill_name))
}

pub fn registry_skill_key(skill: &RegistrySkill) -> Option<String> {
    installed_skill_id(skill)
}
