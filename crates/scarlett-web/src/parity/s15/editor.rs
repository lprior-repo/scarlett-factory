use dioxus::prelude::*;
use dioxus::router::Navigator;

use super::api::{self, ClientError, PublishFailure};
use super::common::{
    FieldError, Notice, PageTitle, ResourceError, ScorerForm, focus, form_summary, invalid,
    set_flash,
};
use super::models::{ProviderList, Sampling, ScorerVersion, StoredScorer};
use super::{
    ScorersRoutes, TITLE_CREATE, TITLE_NOT_FOUND, TITLE_PREVIOUS_VERSION,
    TITLE_UNPUBLISHED_CHANGES, TOAST_DRAFT_SAVED, TOAST_SCORER_CREATED, TOAST_SCORER_PUBLISHED,
    TOAST_VERSION_PUBLISHED,
};

#[component]
pub fn ScorerCreatePage(project_id: String) -> Element {
    let routes = ScorersRoutes::new(project_id);
    let project_id = routes.project_id.clone();
    let mut package_reload = use_signal(|| 0_u64);
    let mut provider_reload = use_signal(|| 0_u64);
    let packages = use_resource(move || async move {
        let _ = package_reload();
        api::system_packages().await
    });
    let providers = use_resource({
        let project_id = project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move {
                let _ = provider_reload();
                api::providers(&project_id).await
            }
        }
    });
    rsx! {
        main { class: "s15-page",
            nav { class: "s15-breadcrumbs", aria_label: "Breadcrumb",
                Link { to: routes.list(), "Scorers" }
                span { "{TITLE_CREATE}" }
            }
            PageTitle { id: "s15-title", title: TITLE_CREATE.to_owned() }
            match &*packages.read() {
                None => rsx! { p { role: "status", "Loading scorer configuration…" } },
                Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "scorer configuration", onretry: move |_| package_reload += 1 } },
                Some(Ok(packages)) if !packages.cms_enabled => rsx! {
                    section { class: "s15-state", role: "alert",
                        h2 { "Scorer creation is unavailable" }
                        p { "The server has disabled stored scorer management." }
                        button { r#type: "button", onclick: move |_| package_reload += 1, "Retry" }
                    }
                },
                Some(Ok(_)) => rsx! {
                    match &*providers.read() {
                        None => rsx! { p { role: "status", "Loading models…" } },
                        Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "models", onretry: move |_| provider_reload += 1 } },
                        Some(Ok(providers)) => rsx! { CreateForm { routes: routes.clone(), project_id: project_id.clone(), providers: providers.clone() } }
                    }
                }
            }
        }
    }
}

#[component]
fn CreateForm(routes: ScorersRoutes, project_id: String, providers: ProviderList) -> Element {
    let navigator = use_navigator();
    let form = use_signal(ScorerForm::new);
    let mut errors = use_signal(Vec::new);
    let mut pending = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    rsx! {
        ScorerEditorForm {
            form,
            errors: errors(),
            providers,
            pending: pending(),
            submit_label: (if pending() { "Creating scorer…" } else if failure().is_some() { "Retry create" } else { "Create scorer" }).to_owned(),
            onsubmit: move |_| {
                let validation = form.peek().errors();
                errors.set(validation.clone());
                if let Some(summary) = form_summary(&validation) {
                    failure.set(Some(summary.to_owned()));
                    focus_first_invalid(&validation);
                    return;
                }
                if pending() { return; }
                pending.set(true);
                failure.set(None);
                let payload = form.peek().payload();
                let expected_name = payload.name.clone();
                let expected_id = super::common::scorer_slug(&expected_name);
                let routes = routes.clone();
                let project_id = project_id.clone();
                spawn(async move {
                    let result = match api::create_scorer(&project_id, &payload).await {
                        Ok(scorer) => Ok(scorer),
                        Err(error) if error.is_transport() => match api::stored_scorer(&project_id, &expected_id).await {
                            Ok(scorer) if scorer.name == expected_name => Ok(scorer),
                            Ok(_) => Err(format!("Create outcome unknown; {expected_id} exists with a different name")),
                            Err(_) => Err(format!("Create outcome unknown: {error}. Retry to verify before submitting again.")),
                        },
                        Err(error) => Err(format!("Failed to create scorer: {error}")),
                    };
                    pending.set(false);
                    match result {
                        Ok(scorer) => {
                            set_flash(TOAST_SCORER_CREATED);
                            navigator.push(routes.detail(&scorer.id));
                        }
                        Err(message) => failure.set(Some(message)),
                    }
                });
            }
        }
        if let Some(message) = failure() {
            Notice { message, error: true }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct EditData {
    scorer: StoredScorer,
    versions: Vec<ScorerVersion>,
    selected: Option<ScorerVersion>,
}

#[component]
pub fn ScorerEditPage(
    project_id: String,
    scorer_id: String,
    #[props(default)] version_id: Option<String>,
) -> Element {
    let routes = ScorersRoutes::new(project_id);
    let project_id = routes.project_id.clone();
    let mut reload = use_signal(|| 0_u64);
    let mut provider_reload = use_signal(|| 0_u64);
    let version_id = version_id.filter(|id| !id.is_empty());
    let request_key = format!(
        "{scorer_id}:{}:{}",
        version_id.as_deref().unwrap_or(""),
        *reload.peek()
    );
    let data = use_resource({
        let scorer_id = scorer_id.clone();
        let version_id = version_id.clone();
        let project_id = project_id.clone();
        move || {
            let scorer_id = scorer_id.clone();
            let version_id = version_id.clone();
            let project_id = project_id.clone();
            let _ = reload();
            async move {
                let selected_scorer_id = scorer_id.clone();
                let selected_project_id = project_id.clone();
                let selected = async move {
                    match version_id {
                        Some(id) => {
                            api::scorer_version(&selected_project_id, &selected_scorer_id, &id)
                                .await
                                .map(Some)
                        }
                        None => Ok(None),
                    }
                };
                let (scorer, versions, selected) = futures::future::join3(
                    api::stored_scorer(&project_id, &scorer_id),
                    api::scorer_versions(&project_id, &scorer_id),
                    selected,
                )
                .await;
                Ok::<EditData, ClientError>(EditData {
                    scorer: scorer?,
                    versions: versions?.versions,
                    selected: selected?,
                })
            }
        }
    });
    let providers = use_resource({
        let project_id = project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move {
                let _ = provider_reload();
                api::providers(&project_id).await
            }
        }
    });
    let snapshot = data.read().clone();
    rsx! {
        main { class: "s15-page",
            nav { class: "s15-breadcrumbs", aria_label: "Breadcrumb",
                Link { to: routes.list(), "Scorers" }
                Link { to: routes.detail(&scorer_id), "{scorer_id}" }
                span { "Edit scorer" }
            }
            PageTitle { id: "s15-title", title: scorer_id.clone() }
            match &snapshot {
                None => rsx! { p { role: "status", "Loading scorer…" } },
                Some(Err(error)) if error.status() == Some(404) => rsx! {
                    section { class: "s15-state", h2 { "{TITLE_NOT_FOUND}" } }
                },
                Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "scorer", onretry: move |_| reload += 1 } },
                Some(Ok(data)) => rsx! {
                    match &*providers.read() {
                        None => rsx! { p { role: "status", "Loading models…" } },
                        Some(Err(error)) => rsx! { ResourceError { error: error.clone(), resource: "models", onretry: move |_| provider_reload += 1 } },
                        Some(Ok(providers)) => rsx! {
                            EditForm {
                                key: "{request_key}",
                                scorer_id: scorer_id.clone(),
                                selected_version: version_id.clone(),
                                routes: routes.clone(),
                                data: data.clone(),
                                providers: providers.clone(),
                                project_id: project_id.clone(),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn EditForm(
    scorer_id: String,
    selected_version: Option<String>,
    routes: ScorersRoutes,
    data: EditData,
    providers: ProviderList,
    project_id: String,
) -> Element {
    let navigator = use_navigator();
    let form = use_signal(|| form_from_edit(&data));
    let errors = use_signal(Vec::new);
    let mut pending = use_signal(|| false);
    let mut message = use_signal(|| None::<(String, bool)>);
    let latest_id = data.versions.first().map(|version| version.id.clone());
    let active_id = data.scorer.active_version_id.clone();
    let unpublished = latest_id.is_some() && latest_id != active_id;
    let select_routes = routes.clone();
    let select_scorer_id = scorer_id.clone();
    let view_latest_routes = routes.clone();
    let view_latest_scorer_id = scorer_id.clone();
    let publish_routes = routes.clone();
    let publish_scorer_id = scorer_id.clone();
    let publish_version = selected_version.clone();
    let publish_project_id = project_id.clone();
    let save_routes = routes.clone();
    let save_scorer_id = scorer_id.clone();
    let save_project_id = project_id.clone();
    let publish_scorer_id_actions = scorer_id.clone();
    let publish_project_id_actions = project_id.clone();
    let publish_routes_actions = routes.clone();
    rsx! {
        div { class: "s15-header",
            if unpublished { span { class: "s15-badge", "{TITLE_UNPUBLISHED_CHANGES}" } }
            label { r#for: "s15-version", "Versions" }
            select {
                id: "s15-version",
                aria_label: "Versions",
                value: selected_version.clone().unwrap_or_default(),
                onchange: move |event| {
                    let selected = event.value();
                    let destination = if selected.is_empty() {
                        select_routes.edit(&select_scorer_id)
                    } else {
                        format!("{}?versionId={}", select_routes.edit(&select_scorer_id), api::encode(&selected))
                    };
                    navigator.replace(destination);
                },
                option { value: "", "Latest" }
                for version in data.versions.clone() {
                    option {
                        key: "{version.id}",
                        value: "{version.id}",
                        "v{version.version_number}"
                        if active_id.as_deref() == Some(version.id.as_str()) { " Published" }
                        else if latest_id.as_deref() == Some(version.id.as_str()) { " Draft" }
                    }
                }
            }
        }
        if selected_version.is_some() {
            section { class: "s15-notice",
                h2 { "{TITLE_PREVIOUS_VERSION}" }
                p { "You are seeing a specific version of the scorer." }
                button {
                    r#type: "button",
                    onclick: move |_| { navigator.replace(view_latest_routes.edit(&view_latest_scorer_id)); },
                    "View latest version"
                }
                button {
                    r#type: "button",
                    disabled: pending() || active_id == selected_version,
                    onclick: move |_| {
                        let Some(version_id) = publish_version.clone() else { return; };
                        if pending() { return; }
                        pending.set(true);
                        message.set(None);
                        let navigator = navigator.clone();
                        let routes = publish_routes.clone();
                        let scorer_id = publish_scorer_id.clone();
                        let project_id = publish_project_id.clone();
                        spawn(async move {
                            let result = api::activate_version(&project_id, &scorer_id, &version_id).await;
                            pending.set(false);
                            match result {
                                Ok(_) => {
                                    set_flash(TOAST_VERSION_PUBLISHED);
                                    navigator.push(routes.detail(&scorer_id));
                                }
                                Err(error) => message.set(Some((format!("Failed to publish version: {error}. Retry Publish this version."), true))),
                            }
                        });
                    },
                    "Publish this version"
                }
            }
        }
        ScorerEditorForm {
            form,
            errors: errors(),
            providers,
            pending: pending(),
            submit_label: (if pending() { "Saving…" } else { "Save" }).to_owned(),
            onsubmit: move |_| submit_edit(false, save_scorer_id.clone(), save_project_id.clone(), form, errors, pending, message, navigator.clone(), save_routes.clone()),
            extra_actions: Some(rsx! {
                button {
                    r#type: "button",
                    class: "s15-primary",
                    disabled: pending(),
                    onclick: move |_| submit_edit(true, publish_scorer_id_actions.clone(), publish_project_id_actions.clone(), form, errors, pending, message, navigator.clone(), publish_routes_actions.clone()),
                    if pending() { "Working…" } else { "Publish" }
                }
            })
        }
        if let Some((text, error)) = message() {
            Notice { message: text, error }
        }
    }
}

#[component]
fn ScorerEditorForm(
    form: Signal<ScorerForm>,
    errors: Vec<(&'static str, &'static str)>,
    providers: ProviderList,
    pending: bool,
    submit_label: String,
    onsubmit: EventHandler<()>,
    #[props(default)] extra_actions: Option<Element>,
) -> Element {
    let current = form();
    let selected_models = providers
        .providers
        .iter()
        .find(|provider| provider.id == current.provider)
        .map(|provider| provider.models.clone())
        .unwrap_or_default();
    let has_provider = providers
        .providers
        .iter()
        .any(|provider| provider.id == current.provider);
    rsx! {
        form {
            class: "s15-editor",
            onsubmit: move |event| {
                event.prevent_default();
                onsubmit.call(());
            },
            section { class: "s15-configuration",
                h2 { "Configuration" }
                label { r#for: "s15-name", "Name" }
                input {
                    id: "s15-name",
                    value: current.name.clone(),
                    placeholder: "My Scorer",
                    aria_invalid: invalid("name", &errors),
                    aria_describedby: "name-error",
                    oninput: move |event| form.write().name = event.value()
                }
                FieldError { field: "name", errors: errors.clone() }
                label { r#for: "s15-description", "Description" }
                textarea {
                    id: "s15-description",
                    value: current.description.clone(),
                    placeholder: "Describe what this scorer does",
                    aria_invalid: invalid("description", &errors),
                    oninput: move |event| form.write().description = event.value()
                }
                FieldError { field: "description", errors: errors.clone() }
                label { r#for: "s15-provider", "Model provider" }
                select {
                    id: "s15-provider",
                    value: current.provider.clone(),
                    aria_invalid: invalid("provider", &errors),
                    onchange: move |event| {
                        let mut form = form.write();
                        form.provider = event.value();
                        form.model.clear();
                    },
                    option { value: "", "Select a provider" }
                    for provider in providers.providers {
                        option { key: "{provider.id}", value: "{provider.id}", "{provider.label}" }
                    }
                }
                FieldError { field: "provider", errors: errors.clone() }
                label { r#for: "s15-model", "Model" }
                select {
                    id: "s15-model",
                    value: current.model.clone(),
                    aria_invalid: invalid("model", &errors),
                    disabled: !has_provider,
                    onchange: move |event| form.write().model = event.value(),
                    option { value: "", "Select a model" }
                    if has_provider {
                        for model in selected_models {
                            option { key: "{model.name()}", value: "{model.name()}", "{model.name()}" }
                        }
                    } else if !current.model.is_empty() {
                        option { value: "{current.model}", "{current.model}" }
                    }
                }
                FieldError { field: "model", errors: errors.clone() }
                fieldset {
                    legend { "Score Range" }
                    label { r#for: "s15-min", "Minimum" }
                    input { id: "s15-min", r#type: "number", value: current.min.clone(), oninput: move |event| form.write().min = event.value() }
                    label { r#for: "s15-max", "Maximum" }
                    input { id: "s15-max", r#type: "number", value: current.max.clone(), oninput: move |event| form.write().max = event.value() }
                }
                fieldset {
                    legend { "Default Sampling" }
                    label { input { r#type: "radio", name: "sampling", checked: !current.ratio, onchange: move |_| form.write().ratio = false, "None" } }
                    label { input { r#type: "radio", name: "sampling", checked: current.ratio, onchange: move |_| form.write().ratio = true, "Ratio" } }
                    if current.ratio {
                        label { r#for: "s15-rate", "Rate (0-1)" }
                        input { id: "s15-rate", r#type: "number", min: "0", max: "1", step: "0.1", value: current.rate.clone(), oninput: move |event| form.write().rate = event.value() }
                    }
                }
                button { r#type: "submit", class: "s15-primary", disabled: pending, "{submit_label}" }
                if let Some(actions) = extra_actions { {actions} }
            }
            section { class: "s15-instructions",
                h2 { "Instructions" }
                p { "Write your scorer's system prompt." }
                label { r#for: "s15-instructions", "Instructions" }
                textarea {
                    id: "s15-instructions",
                    class: "s15-code-editor",
                    placeholder: "Enter scorer instructions",
                    value: current.instructions.clone(),
                    aria_invalid: invalid("instructions", &errors),
                    aria_describedby: "instructions-error",
                    oninput: move |event| form.write().instructions = event.value()
                }
                FieldError { field: "instructions", errors: errors.clone() }
            }
        }
    }
}

fn submit_edit(
    publish: bool,
    scorer_id: String,
    project_id: String,
    form: Signal<ScorerForm>,
    mut errors: Signal<Vec<(&'static str, &'static str)>>,
    mut pending: Signal<bool>,
    mut message: Signal<Option<(String, bool)>>,
    navigator: Navigator,
    routes: ScorersRoutes,
) {
    let validation = form.peek().errors();
    errors.set(validation.clone());
    if let Some(summary) = form_summary(&validation) {
        message.set(Some((summary.to_owned(), true)));
        focus_first_invalid(&validation);
        return;
    }
    if pending() {
        return;
    }
    pending.set(true);
    message.set(None);
    let payload = form.peek().payload();
    spawn(async move {
        let result = if publish {
            api::publish_latest(&project_id, &scorer_id, &payload)
                .await
                .map_err(publish_error)
        } else {
            api::update_scorer(&project_id, &scorer_id, &payload)
                .await
                .map(|_| ())
                .map_err(|error| {
                    if error.is_transport() {
                        format!("Save outcome unknown: {error}. Retry to verify the draft.")
                    } else {
                        format!("Failed to save draft: {error}")
                    }
                })
        };
        pending.set(false);
        match result {
            Ok(()) if publish => {
                set_flash(TOAST_SCORER_PUBLISHED);
                navigator.push(routes.detail(&scorer_id));
            }
            Ok(()) => message.set(Some((TOAST_DRAFT_SAVED.to_owned(), false))),
            Err(text) => message.set(Some((text, true))),
        }
    });
}

fn publish_error(error: PublishFailure) -> String {
    if error.outcome_unknown {
        format!("Publish outcome unknown: {error}")
    } else {
        format!("Failed to publish scorer: {error}")
    }
}

fn form_from_edit(data: &EditData) -> ScorerForm {
    if let Some(version) = &data.selected {
        return form_from_version(version);
    }
    let scorer = &data.scorer;
    let mut form = ScorerForm {
        name: scorer.name.clone(),
        description: scorer.description.clone().unwrap_or_default(),
        provider: scorer
            .model
            .as_ref()
            .map(|model| model.provider.clone())
            .unwrap_or_default(),
        model: scorer
            .model
            .as_ref()
            .map(|model| model.name.clone())
            .unwrap_or_default(),
        instructions: scorer.instructions.clone().unwrap_or_default(),
        ..ScorerForm::new()
    };
    apply_range_and_sampling(
        &mut form,
        scorer.score_range,
        scorer.default_sampling.clone(),
    );
    form
}

fn form_from_version(version: &ScorerVersion) -> ScorerForm {
    let mut form = ScorerForm {
        name: version.name.clone(),
        description: version.description.clone().unwrap_or_default(),
        provider: version
            .model
            .as_ref()
            .map(|model| model.provider.clone())
            .unwrap_or_default(),
        model: version
            .model
            .as_ref()
            .map(|model| model.name.clone())
            .unwrap_or_default(),
        instructions: version.instructions.clone().unwrap_or_default(),
        ..ScorerForm::new()
    };
    apply_range_and_sampling(
        &mut form,
        version.score_range,
        version.default_sampling.clone(),
    );
    form
}

fn apply_range_and_sampling(
    form: &mut ScorerForm,
    range: Option<super::models::ScoreRange>,
    sampling: Option<Sampling>,
) {
    if let Some(range) = range {
        form.min = range.min.to_string();
        form.max = range.max.to_string();
    }
    if let Some(Sampling::Ratio { rate }) = sampling {
        form.ratio = true;
        form.rate = rate.to_string();
    }
}

fn focus_first_invalid(errors: &[(&'static str, &'static str)]) {
    if let Some((field, _)) = errors.first() {
        focus(&format!("s15-{field}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_version_replaces_all_editable_fields() {
        let data = EditData {
            scorer: StoredScorer {
                name: "Latest".to_owned(),
                ..StoredScorer::default()
            },
            versions: vec![],
            selected: Some(ScorerVersion {
                name: "Old".to_owned(),
                description: Some("Old description".to_owned()),
                instructions: Some("Old instructions".to_owned()),
                ..ScorerVersion::default()
            }),
        };
        let form = form_from_edit(&data);
        assert_eq!(form.name, "Old");
        assert_eq!(form.description, "Old description");
        assert_eq!(form.instructions, "Old instructions");
    }
}
