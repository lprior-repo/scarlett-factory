use crate::api::{encode, project_path};
use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::{Deserialize, Serialize};

use crate::ui::{Actions, Button, Field, Icon, SectionHeader};
use crate::{
    api::{self, ApiError},
    shell::ErrorNotice,
};

mod builtin_providers;
mod pack_editor;
mod providers;
use builtin_providers::{BuiltInProviders, ProvidersConfig};
use pack_editor::PackEditor;
use providers::CustomProviders;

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
    #[serde(flatten)]
    packs: PackSet,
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
    #[serde(default)]
    credential_holder: Option<String>,
    #[serde(default)]
    chat_supported: Option<bool>,
    #[serde(default)]
    chat_support_reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ModelCatalog {
    models: Vec<CatalogModel>,
    #[serde(default)]
    fallback_model_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PackSet {
    #[serde(default)]
    model_packs: Vec<ModelPack>,
    #[serde(default)]
    default_model_pack_id: Option<String>,
}

impl PackSet {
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

    fn with_default(packs: &[ModelPack], id: &str) -> Self {
        Self {
            model_packs: packs.to_vec(),
            default_model_pack_id: Some(id.to_owned()),
        }
    }
}

const PROVIDERS_PATH: &str = "/web/config/providers";
const PERSONAL_DEFAULTS: &str = "/web/config/default-model";
const PERSONAL_PACKS: &str = "/web/config/model-packs";
const PERSONAL_CATALOG: &str = "/web/config/models?scope=user";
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

fn catalog_path(project_id: &str) -> String {
    format!("/web/config/models?factoryId={}", encode(project_id))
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

#[derive(Clone, PartialEq)]
enum ModelTarget {
    Factory(String),
    Personal,
}

impl ModelTarget {
    async fn save_packs(&self, packs: &PackSet) -> Result<(), ApiError> {
        match self {
            Self::Factory(id) => save_project(id, packs).await,
            Self::Personal => {
                let response = Request::put(PERSONAL_PACKS)
                    .header("accept", "application/json")
                    .json(packs)?
                    .send()
                    .await?;
                api::decode::<PackSet>(response).await.map(|_| ())
            }
        }
    }
}

#[component]
pub(super) fn ModelSettings(project_id: String) -> Element {
    let mut personal = use_signal(|| false);
    let pending = use_signal(|| false);
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-models",
            h1 { id: "settings-models", "Models" }
            div { class: "segments", role: "group", "aria-label": "Model defaults",
                button { class: if !personal() { "action primary" } else { "action" }, r#type: "button", aria_pressed: !personal(), disabled: pending(), onclick: move |_| personal.set(false), "Factory defaults" }
                button { class: if personal() { "action primary" } else { "action" }, r#type: "button", aria_pressed: personal(), disabled: pending(), onclick: move |_| personal.set(true), "Personal defaults" }
            }
            if personal() {
                PersonalModels { pending }
            } else {
                FactoryModels { key: "{project_id}", project_id, pending }
            }
        }
    }
}

#[component]
fn FactoryModels(project_id: String, pending: Signal<bool>) -> Element {
    let mut project = use_resource(use_reactive!(|project_id| async move {
        api::get::<ProjectResponse>(&project_path(&project_id)).await
    }));
    let mut catalog = use_resource(use_reactive!(|project_id| async move {
        api::get::<ModelCatalog>(&catalog_path(&project_id)).await
    }));
    let access = use_resource(|| api::get::<ProvidersConfig>(PROVIDERS_PATH));
    let writable = access.read().as_ref().and_then(|access| {
        access
            .as_ref()
            .ok()
            .map(|access| access.org_key_admin != Some(false))
    });
    let form = match (&*project.read(), &*catalog.read(), &*access.read()) {
        (Some(Ok(details)), Some(Ok(available)), Some(Ok(_))) => rsx! {
            ModelForm {
                target: ModelTarget::Factory(project_id),
                packs: details.project.packs.clone(),
                saved_scope: details.project.model_scope,
                catalog: Some(available.clone()),
                read_only: writable == Some(false),
                pending,
                on_saved: move |()| { project.restart(); catalog.restart(); },
            }
        },
        (Some(Err(error)), _, _) | (_, Some(Err(error)), _) | (_, _, Some(Err(error))) => {
            rsx! { ErrorNotice { message: error.to_string() } }
        }
        _ => rsx! { p { role: "status", "Loading model settings…" } },
    };
    rsx! {
        {form}
        if let Some(writable) = writable {
            if let Some(Ok(config)) = access.read().as_ref() {
                BuiltInProviders { providers: config.providers.clone(), personal: false }
            }
            CustomProviders { personal: false, writable, pending, on_catalog_change: move |()| catalog.restart() }
        }
    }
}

#[component]
fn PersonalModels(pending: Signal<bool>) -> Element {
    let mut defaults = use_resource(|| api::get::<PackSet>(PERSONAL_DEFAULTS));
    let mut available = use_resource(|| api::get::<ModelCatalog>(PERSONAL_CATALOG));
    let providers = use_resource(|| api::get::<ProvidersConfig>(PROVIDERS_PATH));
    let catalog = available.read();
    let form = match &*defaults.read() {
        Some(Ok(packs)) => rsx! {
            ModelForm {
                target: ModelTarget::Personal,
                packs: packs.clone(),
                saved_scope: None,
                catalog: catalog.as_ref().and_then(|result| result.as_ref().ok()).cloned(),
                read_only: false,
                pending,
                on_saved: move |()| defaults.restart(),
            }
            if let Some(Err(error)) = catalog.as_ref() {
                ErrorNotice { message: error.to_string() }
            }
        },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading your model packs…" } },
    };
    rsx! {
        {form}
        match &*providers.read() {
            Some(Ok(config)) => rsx! { BuiltInProviders { providers: config.providers.clone(), personal: true } },
            Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
            None => rsx! { p { role: "status", "Loading providers…" } },
        }
        CustomProviders { personal: true, writable: true, pending, on_catalog_change: move |()| available.restart() }
    }
}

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
    available: Option<bool>,
    chat_warning: Option<String>,
}

#[derive(Clone, PartialEq)]
struct CatalogRow {
    id: String,
    detail: String,
    chat_warning: Option<String>,
}

fn pack_rows(packs: &[ModelPack], catalog: Option<&ModelCatalog>) -> Vec<PackRow> {
    packs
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
                    available: catalog.map(|catalog| {
                        catalog
                            .models
                            .iter()
                            .any(|entry| entry.id == model.model_id)
                    }),
                    chat_warning: catalog
                        .and_then(|catalog| {
                            catalog
                                .models
                                .iter()
                                .find(|entry| entry.id == model.model_id)
                        })
                        .filter(|entry| entry.chat_supported == Some(false))
                        .map(|entry| chat_warning(entry.chat_support_reason.as_deref())),
                })
                .collect(),
        })
        .collect()
}

fn chat_warning(reason: Option<&str>) -> String {
    format!(
        "Not supported in chat yet{}",
        reason.map_or_else(String::new, |reason| format!(": {reason}"))
    )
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
                chat_warning: (entry.chat_supported == Some(false))
                    .then(|| chat_warning(entry.chat_support_reason.as_deref())),
            }
        })
        .collect()
}

fn model_facts(
    personal: bool,
    scope_label: &str,
    default_name: &str,
    fallback: Option<&str>,
) -> Element {
    rsx! {
        dl { class: "facts",
            if !personal {
                dt { "Model scope" }
                dd { "{scope_label}" }
            }
            dt { "Default pack" }
            dd { "{default_name}" }
            if let Some(fallback) = fallback {
                dt { "Start model fallback" }
                dd { "{fallback}" }
            }
        }
    }
}

fn available_models(catalog_view: &[CatalogRow]) -> Element {
    rsx! {
        section { aria_label: "Available models",
            SectionHeader { title: "Available models".to_owned() }
            if catalog_view.is_empty() {
                p { class: "muted", role: "status", "No models are available in this scope." }
            } else {
                ul { class: "model-list",
                    for entry in catalog_view.iter() {
                        li { key: "{entry.id}",
                            code { "{entry.id}" }
                            span { class: "muted", " · {entry.detail}" }
                            if let Some(warning) = &entry.chat_warning {
                                span { class: "error", " · {warning}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ModelForm(
    target: ModelTarget,
    packs: PackSet,
    saved_scope: Option<ModelScope>,
    catalog: Option<ModelCatalog>,
    read_only: bool,
    pending: Signal<bool>,
    on_saved: EventHandler<()>,
) -> Element {
    let saved_pack = packs.default_model_pack_id.clone().unwrap_or_default();
    let mut selected_pack = use_signal(|| saved_pack.clone());
    let mut selected_scope = use_signal(move || saved_scope);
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

    let project_id = match &target {
        ModelTarget::Factory(id) => Some(id.clone()),
        ModelTarget::Personal => None,
    };
    let personal = project_id.is_none();

    let save_scope = move |_| {
        let (Some(project_id), Some(scope)) = (project_id.clone(), selected_scope()) else {
            return;
        };
        spawn(async move {
            commit(
                save_project(&project_id, &ScopePatch { model_scope: scope }),
                pending,
                failure,
                finish,
            )
            .await;
        });
    };

    let editor = match editing() {
        Some(PackEdit::New) => Some(("new".to_owned(), None)),
        Some(PackEdit::Existing(id)) => packs
            .model_packs
            .iter()
            .find(|pack| pack.id == id)
            .map(|pack| (format!("pack-{}", pack.id), Some(pack.clone()))),
        None => None,
    };

    let scope_label = saved_scope.map_or("Not set", ModelScope::label);
    let default_name = packs
        .model_packs
        .iter()
        .find(|pack| Some(&pack.id) == packs.default_model_pack_id.as_ref())
        .map_or("None", |pack| pack.name.as_str())
        .to_owned();
    let fallback = catalog
        .as_ref()
        .and_then(|catalog| catalog.fallback_model_id.as_deref());
    let packs_view = pack_rows(&packs.model_packs, catalog.as_ref());
    let catalog_view = catalog.as_ref().map_or_else(Vec::new, catalog_rows);
    let pack_saveable = !selected_pack().is_empty() && selected_pack() != saved_pack;
    let scope_saveable = selected_scope().is_some() && selected_scope() != saved_scope;
    let scope_key = selected_scope().map_or("", ModelScope::key);
    let scope_description = selected_scope().map_or("", ModelScope::description);
    let editor_packs = if editor.is_some() {
        packs.model_packs.clone()
    } else {
        Vec::new()
    };
    let submit_pack = EventHandler::new(move |change| {
        let models = &packs.model_packs;
        let default = packs.default_model_pack_id.as_deref();
        let next = match change {
            PackChange::SetDefault(id) => PackSet::with_default(models, &id),
            PackChange::Save(pack) => PackSet::with_pack(models, default, pack),
            PackChange::Remove(id) => PackSet::without_pack(models, default, &id),
        };
        let target = target.clone();
        spawn(async move {
            commit(target.save_packs(&next), pending, failure, finish).await;
        });
    });

    rsx! {
        div {
            class: "model-defaults",
            id: if personal { "personal-defaults" } else { "factory-defaults" },
            if !personal {
                p { class: "muted", "Model packs and model scope for this factory." }
            }
            if read_only {
                p { class: "muted", "Organization administrator access is required to change model settings." }
            }

            {model_facts(personal, scope_label, &default_name, fallback)}

            SectionHeader { title: if personal { "Your model packs".to_owned() } else { "Model packs".to_owned() },
                if !read_only {
                    Button { primary: true, icon: Some(Icon::Add), disabled: pending() || packs_view.len() >= MAX_PACKS,
                        onclick: move |_| { removing.set(None); editing.set(Some(PackEdit::New)); },
                        "New pack"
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
            if packs_view.is_empty() {
                p { class: "muted", role: "status",
                    if personal { "You have no model packs." } else { "This factory has no model packs." }
                }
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
                            ul { class: "model-list",
                                for model in pack.models.iter() {
                                    li { key: "{model.id}",
                                        code { "{model.id}" }
                                        span { class: "muted", " · {model.detail}" }
                                        if let Some(warning) = &model.chat_warning {
                                            span { class: "error", " · {warning}" }
                                        }
                                        match model.available {
                                            Some(true) => rsx! { span { class: "muted", " · available" } },
                                            Some(false) => rsx! { span { class: "error", " · not available in this scope" } },
                                            None => rsx! {},
                                        }
                                    }
                                }
                            }
                            if !read_only {
                                Actions {
                                    button { class: "action", r#type: "button", disabled: pending(),
                                        aria_label: format!("Edit {}", pack.name),
                                        onclick: { let id = pack.id.clone(); move |_| {
                                            removing.set(None);
                                            editing.set(Some(PackEdit::Existing(id.clone())));
                                        }},
                                        "Edit"
                                    }
                                    button { class: "action", r#type: "button", disabled: pending(),
                                        aria_label: format!("Remove {}", pack.name),
                                        onclick: { let id = pack.id.clone(); move |_| {
                                            editing.set(None);
                                            removing.set(Some(id.clone()));
                                        }},
                                        "Remove"
                                    }
                                }
                                if removing.read().as_deref() == Some(pack.id.as_str()) {
                                    section { class: "confirmation", "aria-label": "Confirm removing {pack.name}",
                                        p { "Remove {pack.name}?" }
                                        Actions {
                                            Button { primary: true, disabled: pending(),
                                                onclick: { let id = pack.id.clone(); move |_| submit_pack.call(PackChange::Remove(id.clone())) },
                                                "Remove pack"
                                            }
                                            Button { disabled: pending(), onclick: move |_| removing.set(None), "Cancel" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if !read_only {
                    Actions {
                        Button { primary: true, disabled: pending() || !pack_saveable,
                            onclick: move |_| submit_pack.call(PackChange::SetDefault(selected_pack())),
                            "Save default pack"
                        }
                    }
                }
            }

            if !personal {
                section { class: "model-scope",
                    SectionHeader { title: "Model scope".to_owned() }
                    Field { id: "settings-model-scope".to_owned(), label: "Scope".to_owned(),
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
                    }
                    if !scope_description.is_empty() {
                        p { class: "muted", "{scope_description}" }
                    }
                    if !read_only {
                        p { class: "muted", "Changing the model scope requires organization administrator access." }
                        Actions {
                            Button { primary: true, disabled: pending() || !scope_saveable, onclick: save_scope, "Save model scope" }
                        }
                    }
                }
            }

            if catalog.is_some() {
                {available_models(&catalog_view)}
            }

            if let Some(message) = failure() {
                p { class: "error", role: "alert", "{message}" }
            }
        }
    }
}

async fn commit(
    save: impl Future<Output = Result<(), ApiError>>,
    mut pending: Signal<bool>,
    mut failure: Signal<Option<String>>,
    on_saved: EventHandler<()>,
) {
    if pending() {
        return;
    }
    pending.set(true);
    failure.set(None);
    match save.await {
        Ok(()) => on_saved.call(()),
        Err(error) => failure.set(Some(error.to_string())),
    }
    pending.set(false);
}

#[cfg(test)]
mod passive_view_tests {
    use super::{CatalogRow, available_models, model_facts};
    use dioxus::core::{DynamicNode, NoOpMutations, TemplateNode};
    use dioxus::prelude::*;

    fn observe(component: fn() -> Element) -> (Vec<&'static str>, String) {
        let mut dom = VirtualDom::new(component);
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .rev()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut tags = Vec::new();
        let mut text = String::new();
        while let Some((vnode, node)) = nodes.pop() {
            match node {
                TemplateNode::Text { text: value } => text.push_str(value),
                TemplateNode::Element { tag, children, .. } => {
                    tags.push(*tag);
                    nodes.extend(children.iter().rev().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push_str(&value.value),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().rev().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .rev()
                                .map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(scope) = component.mounted_scope(*id, vnode, &dom) {
                            let child = scope.root_node();
                            nodes.extend(
                                child.template.roots.iter().rev().map(|node| (child, node)),
                            );
                        }
                    }
                },
            }
        }
        (tags, text)
    }

    #[test]
    fn factory_facts_keep_scope_default_and_fallback_order() {
        fn view() -> Element {
            model_facts(
                false,
                "Example scope",
                "Example pack",
                Some("Example fallback"),
            )
        }
        let (tags, text) = observe(view);
        assert_eq!(tags, ["dl", "dt", "dd", "dt", "dd", "dt", "dd"]);
        assert_eq!(
            text,
            "Model scopeExample scopeDefault packExample packStart model fallbackExample fallback"
        );
    }

    #[test]
    fn personal_facts_omit_scope_and_absent_fallback() {
        fn view() -> Element {
            model_facts(true, "Unused", "Example pack", None)
        }
        let (tags, text) = observe(view);
        assert_eq!(tags, ["dl", "dt", "dd"]);
        assert_eq!(text, "Default packExample pack");
    }

    #[test]
    fn empty_catalog_keeps_message_without_list() {
        fn view() -> Element {
            available_models(&[])
        }
        let (tags, text) = observe(view);
        assert!(tags.contains(&"section"));
        assert!(!tags.contains(&"ul"));
        assert!(text.contains("No models are available in this scope."));
    }

    #[test]
    fn populated_catalog_preserves_rows_detail_and_optional_warning() {
        fn view() -> Element {
            available_models(&[
                CatalogRow {
                    id: "example-a".into(),
                    detail: "First detail".into(),
                    chat_warning: None,
                },
                CatalogRow {
                    id: "example-b".into(),
                    detail: "Second detail".into(),
                    chat_warning: Some("Example warning".into()),
                },
            ])
        }
        let (tags, text) = observe(view);
        assert_eq!(tags.iter().filter(|&&tag| tag == "li").count(), 2);
        assert_eq!(tags.iter().filter(|&&tag| tag == "code").count(), 2);
        assert!(
            text.ends_with("example-a · First detailexample-b · Second detail · Example warning")
        );
    }
}
