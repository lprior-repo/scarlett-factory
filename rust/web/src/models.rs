use dioxus::prelude::*;
use gloo_net::http::Request;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use crate::{
    ErrorNotice,
    api::{self, ApiError},
};

mod pack_editor;
use pack_editor::PackEditor;

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ModelScope {
    Factory,
    User,
    Hybrid,
}

const SCOPES: [ModelScope; 3] = [ModelScope::Factory, ModelScope::User, ModelScope::Hybrid];

impl ModelScope {
    fn parse(value: &str) -> Option<Self> {
        SCOPES.into_iter().find(|scope| scope.key() == value)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Factory => "factory",
            Self::User => "user",
            Self::Hybrid => "hybrid",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Factory => "Factory",
            Self::User => "User",
            Self::Hybrid => "Hybrid",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Factory => "Runs and sessions use the factory's models and keys.",
            Self::User => "Runs and sessions use the session owner's models and keys.",
            Self::Hybrid => {
                "Work-item runs use the factory's models and keys; interactive sessions use the owner's."
            }
        }
    }
}

/// One model in a pack. `thinking_level` is shown and sent back exactly as the server spells it;
/// the server validates it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct PackModel {
    model_id: String,
    thinking_level: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct ModelPack {
    id: String,
    name: String,
    models: Vec<PackModel>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ModelProject {
    #[serde(default)]
    model_scope: Option<ModelScope>,
    #[serde(default)]
    model_packs: Vec<ModelPack>,
    #[serde(default)]
    default_model_pack_id: Option<String>,
}

#[derive(Deserialize)]
struct ProjectResponse {
    project: ModelProject,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    id: String,
    provider: String,
    model_name: String,
    #[serde(default)]
    credential_label: Option<String>,
    /// `personal`, `organization` or `deployment`, as the server reports it.
    #[serde(default)]
    credential_holder: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ModelCatalog {
    models: Vec<CatalogModel>,
    #[serde(default)]
    fallback_model_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct ModelState {
    project: ModelProject,
    catalog: ModelCatalog,
    read_only: bool,
}

/// `PATCH /web/factory/projects/:id` body for any pack change. The server takes the whole pack set
/// and the default together, so every change sends the full set back.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PackPatch {
    model_packs: Vec<ModelPack>,
    default_model_pack_id: Option<String>,
}

impl PackPatch {
    /// Replaces the pack with the same id, or appends it. The current default is kept; a new
    /// pack becomes the default only when none is set.
    fn with_pack(packs: &[ModelPack], default: Option<&str>, pack: ModelPack) -> Self {
        let id = pack.id.clone();
        let mut model_packs = packs.to_vec();
        match model_packs.iter_mut().find(|item| item.id == id) {
            Some(slot) => *slot = pack,
            None => model_packs.push(pack),
        }
        Self {
            model_packs,
            default_model_pack_id: Some(default.map_or(id, str::to_owned)),
        }
    }

    /// Removes a pack. The default stays when it survives; otherwise the first remaining pack
    /// becomes the default, or none when no pack remains.
    fn without_pack(packs: &[ModelPack], default: Option<&str>, id: &str) -> Self {
        let model_packs: Vec<ModelPack> =
            packs.iter().filter(|pack| pack.id != id).cloned().collect();
        let default_model_pack_id = match default {
            Some(current) if model_packs.iter().any(|pack| pack.id == current) => {
                Some(current.to_owned())
            }
            _ => model_packs.first().map(|pack| pack.id.clone()),
        };
        Self {
            model_packs,
            default_model_pack_id,
        }
    }

    /// Makes an existing pack the default and leaves the pack list unchanged.
    fn with_default(packs: &[ModelPack], id: &str) -> Self {
        Self {
            model_packs: packs.to_vec(),
            default_model_pack_id: Some(id.to_owned()),
        }
    }
}

/// `GET /web/config/providers`; `orgKeyAdmin` is absent for administrators and `false` otherwise.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProvidersConfig {
    #[serde(default)]
    org_key_admin: Option<bool>,
}

const PROVIDERS_PATH: &str = "/web/config/providers";
const MAX_PACKS: usize = 8;
const MAX_MODELS: usize = 4;
const MAX_NAME: usize = 40;
const DEFAULT_THINKING: &str = "medium";
const THINKING_LEVELS: [(&str, &str); 6] = [
    ("off", "Off"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
];

/// Why a pack name cannot be saved, or `None` when it is usable. `except` is the pack being renamed.
fn name_error(name: &str, packs: &[ModelPack], except: Option<&str>) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Some("Give the pack a name");
    }
    if name.chars().take(MAX_NAME + 1).count() > MAX_NAME {
        return Some("A pack name is at most 40 characters");
    }
    let folded = name.to_lowercase();
    packs
        .iter()
        .any(|pack| Some(pack.id.as_str()) != except && pack.name.trim().to_lowercase() == folded)
        .then_some("Another pack already has this name")
}

#[derive(Clone, PartialEq)]
enum PackEdit {
    New,
    Existing(String),
}

enum PackChange {
    SetDefault(String),
    Save(ModelPack),
    Remove(String),
}

/// `PATCH /web/factory/projects/:id` body for a scope change (organization administrators only).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopePatch {
    model_scope: ModelScope,
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

fn project_path(project_id: &str) -> String {
    format!(
        "/web/factory/projects/{}",
        utf8_percent_encode(project_id, URI_COMPONENT)
    )
}

fn catalog_path(project_id: &str) -> String {
    format!(
        "/web/config/models?factoryId={}",
        utf8_percent_encode(project_id, URI_COMPONENT)
    )
}

async fn load_models(project_id: String) -> Result<ModelState, ApiError> {
    let project_url = project_path(&project_id);
    let catalog_url = catalog_path(&project_id);
    let (project, catalog, providers) = futures::try_join!(
        api::get::<ProjectResponse>(&project_url),
        api::get::<ModelCatalog>(&catalog_url),
        api::get::<ProvidersConfig>(PROVIDERS_PATH),
    )?;
    Ok(ModelState {
        project: project.project,
        catalog,
        read_only: providers.org_key_admin == Some(false),
    })
}

async fn save_project<T: Serialize>(project_id: &str, patch: &T) -> Result<(), ApiError> {
    let response = Request::patch(&project_path(project_id))
        .header("accept", "application/json")
        .json(patch)?
        .send()
        .await?;
    if response.ok() {
        return Ok(());
    }
    let status = response.status();
    let message = response
        .json::<Failure>()
        .await
        .ok()
        .and_then(|failure| failure.message.or(failure.error));
    Err(ApiError::Http { status, message })
}

#[component]
pub(super) fn ModelSettings(project_id: String) -> Element {
    let mut loaded = use_resource(use_reactive!(|project_id| load_models(project_id)));
    match &*loaded.read() {
        Some(Ok(state)) => rsx! {
            ModelForm {
                key: "{project_id}",
                project_id: project_id.clone(),
                project: state.project.clone(),
                catalog: state.catalog.clone(),
                read_only: state.read_only,
                on_saved: move |()| loaded.restart(),
            }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading model settings…" } },
    }
}

/// Display rows precomputed from the server data, so the rsx below only reads plain fields.
#[derive(Clone, PartialEq)]
struct PackRow {
    id: String,
    name: String,
    models: Vec<ModelRow>,
}

#[derive(Clone, PartialEq)]
struct ModelRow {
    id: String,
    detail: String,
    available: bool,
}

#[derive(Clone, PartialEq)]
struct CatalogRow {
    id: String,
    detail: String,
}

fn pack_rows(project: &ModelProject, catalog: &ModelCatalog) -> Vec<PackRow> {
    project
        .model_packs
        .iter()
        .map(|pack| PackRow {
            id: pack.id.clone(),
            name: pack.name.clone(),
            models: pack
                .models
                .iter()
                .map(|model| ModelRow {
                    id: model.model_id.clone(),
                    detail: format!("thinking {}", model.thinking_level),
                    available: catalog
                        .models
                        .iter()
                        .any(|entry| entry.id == model.model_id),
                })
                .collect(),
        })
        .collect()
}

fn catalog_rows(catalog: &ModelCatalog) -> Vec<CatalogRow> {
    catalog
        .models
        .iter()
        .map(|entry| {
            let mut detail = format!("{} · {}", entry.model_name, entry.provider);
            if let Some(label) = &entry.credential_label {
                detail.push_str(" · ");
                detail.push_str(label);
            }
            if let Some(holder) = &entry.credential_holder {
                detail.push_str(" · key: ");
                detail.push_str(holder);
            }
            CatalogRow {
                id: entry.id.clone(),
                detail,
            }
        })
        .collect()
}

#[component]
fn ModelForm(
    project_id: String,
    project: ModelProject,
    catalog: ModelCatalog,
    read_only: bool,
    on_saved: EventHandler<()>,
) -> Element {
    let saved_pack = project.default_model_pack_id.clone().unwrap_or_default();
    let saved_scope = project.model_scope;
    let mut selected_pack = use_signal(|| saved_pack.clone());
    let mut selected_scope = use_signal(move || saved_scope);
    let pending = use_signal(|| false);
    let failure = use_signal(|| None::<String>);
    let mut editing = use_signal(|| None::<PackEdit>);
    let mut removing = use_signal(|| None::<String>);
    let synced_default = saved_pack.clone();
    use_effect(use_reactive!(|(synced_default, saved_scope)| {
        selected_pack.set(synced_default);
        selected_scope.set(saved_scope);
    }));
    let finish = EventHandler::new(move |()| {
        editing.set(None);
        removing.set(None);
        on_saved.call(());
    });

    let pack_project = project_id.clone();

    let save_scope = {
        let project_id = project_id.clone();
        move |_| {
            let Some(scope) = selected_scope() else {
                return;
            };
            let project_id = project_id.clone();
            spawn(async move {
                commit(
                    project_id,
                    &ScopePatch { model_scope: scope },
                    pending,
                    failure,
                    finish,
                )
                .await;
            });
        }
    };

    let editor = match editing() {
        Some(PackEdit::New) => Some(("new".to_owned(), None)),
        Some(PackEdit::Existing(id)) => project
            .model_packs
            .iter()
            .find(|pack| pack.id == id)
            .map(|pack| (format!("pack-{}", pack.id), Some(pack.clone()))),
        None => None,
    };

    let scope_label = saved_scope.map_or("Not set", ModelScope::label);
    let default_name = project
        .model_packs
        .iter()
        .find(|pack| Some(&pack.id) == project.default_model_pack_id.as_ref())
        .map_or("None", |pack| pack.name.as_str())
        .to_owned();
    let fallback = catalog.fallback_model_id.clone();
    let packs_view = pack_rows(&project, &catalog);
    let catalog_view = catalog_rows(&catalog);
    let pack_saveable = !selected_pack().is_empty() && selected_pack() != saved_pack;
    let scope_saveable = selected_scope().is_some() && selected_scope() != saved_scope;
    let scope_key = selected_scope().map_or("", ModelScope::key);
    let scope_description = selected_scope().map_or("", ModelScope::description);
    let editor_packs = if editor.is_some() {
        project.model_packs.clone()
    } else {
        Vec::new()
    };
    let submit_pack = EventHandler::new(move |change| {
        let packs = &project.model_packs;
        let default = project.default_model_pack_id.as_deref();
        let patch = match change {
            PackChange::SetDefault(id) => PackPatch::with_default(packs, &id),
            PackChange::Save(pack) => PackPatch::with_pack(packs, default, pack),
            PackChange::Remove(id) => PackPatch::without_pack(packs, default, &id),
        };
        let project_id = pack_project.clone();
        spawn(async move {
            commit(project_id, &patch, pending, failure, finish).await;
        });
    });

    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-models",
            h1 { id: "settings-models", "Models" }
            p { class: "muted", "Model packs and model scope for this factory." }
            if read_only {
                p { class: "muted", "Organization administrator access is required to change model settings." }
            }

            dl {
                dt { "Model scope" }
                dd { "{scope_label}" }
                dt { "Default pack" }
                dd { "{default_name}" }
                if let Some(fallback) = fallback {
                    dt { "Start model fallback" }
                    dd { "{fallback}" }
                }
            }

            h2 { "Model packs" }
            if !read_only {
                button { r#type: "button", disabled: pending() || packs_view.len() >= MAX_PACKS,
                    onclick: move |_| { removing.set(None); editing.set(Some(PackEdit::New)); },
                    "New pack"
                }
            }
            if packs_view.is_empty() {
                p { class: "muted", role: "status", "This factory has no model packs." }
            } else {
                fieldset { class: "model-packs",
                    legend { "Default pack" }
                    for pack in packs_view.iter() {
                        div { key: "{pack.id}", class: "model-pack",
                            label { class: "pack-choice",
                                input {
                                    r#type: "radio",
                                    name: "default-model-pack",
                                    value: "{pack.id}",
                                    checked: selected_pack() == pack.id,
                                    disabled: read_only || pending(),
                                    onchange: {
                                        let id = pack.id.clone();
                                        move |_| selected_pack.set(id.clone())
                                    },
                                }
                                strong { "{pack.name}" }
                            }
                            ul {
                                for model in pack.models.iter() {
                                    li { key: "{model.id}",
                                        code { "{model.id}" }
                                        span { class: "muted", " · {model.detail}" }
                                        if model.available {
                                            span { class: "muted", " · available" }
                                        } else {
                                            span { class: "error", " · not available in this scope" }
                                        }
                                    }
                                }
                            }
                            if !read_only {
                                button { r#type: "button", disabled: pending(),
                                    "aria-label": "Edit {pack.name}",
                                    onclick: { let id = pack.id.clone(); move |_| {
                                        removing.set(None);
                                        editing.set(Some(PackEdit::Existing(id.clone())));
                                    }},
                                    "Edit"
                                }
                                button { r#type: "button", disabled: pending(),
                                    "aria-label": "Remove {pack.name}",
                                    onclick: { let id = pack.id.clone(); move |_| {
                                        editing.set(None);
                                        removing.set(Some(id.clone()));
                                    }},
                                    "Remove"
                                }
                                if removing.read().as_deref() == Some(pack.id.as_str()) {
                                    section { "aria-label": "Confirm removing {pack.name}",
                                        p { "Remove {pack.name}?" }
                                        button { r#type: "button", disabled: pending(),
                                            onclick: { let id = pack.id.clone(); move |_| submit_pack.call(PackChange::Remove(id.clone())) },
                                            "Remove pack"
                                        }
                                        button { r#type: "button", disabled: pending(),
                                            onclick: move |_| removing.set(None), "Cancel"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if !read_only {
                    button {
                        r#type: "button",
                        disabled: pending() || !pack_saveable,
                        onclick: move |_| submit_pack.call(PackChange::SetDefault(selected_pack())),
                        "Save default pack"
                    }
                }
            }
            if !read_only && let Some((editor_key, current)) = editor {
                PackEditor {
                    key: "{editor_key}",
                    initial: current,
                    packs: editor_packs,
                    model_ids: catalog_view.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(),
                    busy: pending(),
                    on_save: move |pack| submit_pack.call(PackChange::Save(pack)),
                    on_cancel: move |()| editing.set(None),
                }
            }

            h2 { "Model scope" }
            label { r#for: "settings-model-scope", "Scope" }
            select {
                id: "settings-model-scope",
                disabled: read_only || pending(),
                value: "{scope_key}",
                onchange: move |event| selected_scope.set(ModelScope::parse(&event.value())),
                if saved_scope.is_none() {
                    option { value: "", disabled: true, "Choose a scope" }
                }
                for option in SCOPES {
                    option { key: "{option.key()}", value: "{option.key()}", "{option.label()}" }
                }
            }
            if !scope_description.is_empty() {
                p { class: "muted", "{scope_description}" }
            }
            if !read_only {
                p { class: "muted", "Changing the model scope requires organization administrator access." }
                button {
                    r#type: "button",
                    disabled: pending() || !scope_saveable,
                    onclick: save_scope,
                    "Save model scope"
                }
            }

            h2 { "Available models" }
            if catalog_view.is_empty() {
                p { class: "muted", role: "status", "No models are available in this scope." }
            } else {
                ul {
                    for entry in catalog_view.iter() {
                        li { key: "{entry.id}",
                            code { "{entry.id}" }
                            span { class: "muted", " · {entry.detail}" }
                        }
                    }
                }
            }

            if let Some(message) = failure() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
    }
}

async fn commit<T: Serialize>(
    project_id: String,
    patch: &T,
    mut pending: Signal<bool>,
    mut failure: Signal<Option<String>>,
    on_saved: EventHandler<()>,
) {
    if pending() {
        return;
    }
    pending.set(true);
    failure.set(None);
    match save_project(&project_id, patch).await {
        Ok(()) => on_saved.call(()),
        Err(error) => failure.set(Some(error.to_string())),
    }
    pending.set(false);
}
