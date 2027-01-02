use std::collections::{BTreeMap, BTreeSet};

use dioxus::{prelude::*, router::Navigator};
use serde::Deserialize;
use serde_json::Value;

use super::ScreenContext;
use super::api::{BuilderClient, ClientError, RequestSpec, StreamEvent, encode};
use super::common::{sleep_ms, visible_error};
use super::model::{
    SelectedModel, SelectedModelContext, StreamInstallInput, Template, TemplateInstallInput,
    TemplateInstallState, TemplateSource, install_branch, install_url, is_network_error, matches_search,
    missing_variables, network_install_error,
};

const MODELS_URL: &str = "/api/editor/builder/models/available";
const PROVIDERS: [(&str, &str); 4] = [
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("groq", "Groq"),
    ("google", "Google"),
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
struct ModelProvider {
    id: String,
    name: String,
    models: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
struct ModelList {
    providers: Vec<ModelProvider>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Filters {
    search: String,
    tag: String,
    provider: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct InstallView {
    state: TemplateInstallState,
    failure: Option<String>,
    validation_errors: Vec<Value>,
    success: bool,
    busy: bool,
    attempted: bool,
}

fn terminal_failure(state: &TemplateInstallState) -> Option<String> {
    if state.is_complete() {
        None
    } else {
        Some(
            state
                .error
                .clone()
                .unwrap_or_else(|| match state.status.as_deref() {
                    Some("canceled" | "cancelled") => "Template installation was canceled.".into(),
                    _ => "Template installation did not complete.".into(),
                }),
        )
    }
}

fn resumable_run(state: &TemplateInstallState) -> Option<&str> {
    let terminal = matches!(state.phase.as_deref(), Some("completed" | "error"))
        || matches!(
            state.status.as_deref(),
            Some("success" | "failed" | "canceled" | "cancelled" | "completed")
        );
    if terminal {
        None
    } else {
        state.run_id.as_deref()
    }
}

fn apply_install(
    view: &mut InstallView,
    state: TemplateInstallState,
    validation_errors: Vec<Value>,
) {
    view.success = state.is_complete();
    view.failure = terminal_failure(&state);
    view.validation_errors = validation_errors;
    view.state = state;
    view.busy = false;
    view.attempted = true;
}

fn filtered_templates<'a>(templates: &'a [Template], filters: &Filters) -> Vec<&'a Template> {
    templates
        .iter()
        .filter(|template| {
            matches_search(&template.title, &template.description, &filters.search)
                && (filters.tag.is_empty() || template.tags.iter().any(|tag| tag == &filters.tag))
                && (filters.provider.is_empty()
                    || template
                        .supported_providers
                        .iter()
                        .any(|provider| provider == &filters.provider))
        })
        .collect()
}

fn sorted_values(values: impl Iterator<Item = String>) -> Vec<String> {
    values.collect::<BTreeSet<_>>().into_iter().collect()
}

fn repo_name(url: &str) -> &str {
    url.trim_end_matches('/').rsplit('/').next().unwrap_or(url)
}

fn template_repo(template: &Template) -> String {
    if template.github_url.is_empty() {
        format!("template-{}", template.slug)
    } else {
        repo_name(&template.github_url).to_owned()
    }
}

fn install_input(
    template: &Template,
    variables: BTreeMap<String, String>,
    provider: &str,
    model: &str,
) -> StreamInstallInput {
    StreamInstallInput {
        input_data: TemplateInstallInput {
            repo: template.github_url.clone(),
            ref_: "main".into(),
            slug: template.slug.clone(),
            variables,
        },
        request_context: SelectedModelContext::new(SelectedModel {
            provider: provider.into(),
            model_id: model.into(),
        }),
    }
}

fn state_validation_errors(events: &[StreamEvent]) -> Vec<Value> {
    events
        .iter()
        .rev()
        .find_map(|event| {
            let StreamEvent::Data(record) = event else {
                return None;
            };
            record
                .get("payload")?
                .get("validationResults")?
                .get("errors")?
                .as_array()
                .cloned()
        })
        .unwrap_or_default()
}

fn records(events: Vec<StreamEvent>, run_id: &str) -> TemplateInstallState {
    let mut state = TemplateInstallState {
        run_id: Some(run_id.into()),
        ..Default::default()
    };
    for event in events {
        if let StreamEvent::Data(record) = event {
            state.apply(&record);
        }
    }
    state
}

fn snapshot_state(value: &Value, run_id: &str) -> TemplateInstallState {
    let snapshot = value.get("snapshot").unwrap_or(value);
    let result = snapshot.get("result");
    let success = result
        .and_then(|result| result.get("success"))
        .and_then(Value::as_bool);
    let status = snapshot
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut state = TemplateInstallState {
        run_id: Some(run_id.into()),
        ..Default::default()
    };
    match (status, success) {
        ("success", Some(true)) => {
            state.status = Some("success".into());
            state.phase = Some("completed".into());
        }
        (_, Some(false)) => {
            state.status = Some("failed".into());
            state.phase = Some("error".into());
            state.error = result
                .and_then(|result| result.get("message").or_else(|| result.get("error")))
                .map(error_message)
                .or_else(|| Some("Template installation failed".into()));
        }
        ("failed" | "canceled" | "cancelled", _) => {
            state.status = Some(status.into());
            state.phase = Some("error".into());
            state.error = snapshot
                .get("error")
                .map(error_message)
                .or_else(|| Some("Template installation failed".into()));
        }
        ("running", _) => {
            state.status = Some("running".into());
            state.phase = Some("processing".into());
        }
        _ => {}
    }
    state
}

fn error_message(value: &Value) -> String {
    match value {
        Value::String(message) => message.clone(),
        Value::Null => "Unknown error".into(),
        value => value.to_string(),
    }
}

fn validation_failure(run: &Value) -> Option<(String, Vec<Value>)> {
    let result = run.get("snapshot")?.get("result")?;
    let validation = result.get("validationResults")?;
    let count = validation
        .get("remainingErrors")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if validation.get("valid").and_then(Value::as_bool) == Some(false) && count > 0 {
        let errors = validation
            .get("errors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        return Some((
            format!(
                "Template installation completed but {count} validation issue{} remain unresolved. The template may still be functional, but you should review and fix these issues.",
                if count == 1 { "" } else { "s" }
            ),
            errors,
        ));
    }
    None
}

async fn load_models(client: &BuilderClient) -> Result<ModelList, ClientError> {
    client.get(MODELS_URL.into()).await
}

fn catalogue_match(templates: &[Template], slug: &str) -> Option<Template> {
    templates
        .iter()
        .find(|template| {
            template.slug == slug
                || (slug.starts_with("template-") && format!("template-{}", template.slug) == slug)
        })
        .cloned()
}

fn repository_slug(slug: &str) -> &str {
    slug.strip_prefix("template-").unwrap_or(slug)
}

async fn load_template(client: &BuilderClient, source: &TemplateSource, slug: &str) -> Result<Template, ClientError> {
    if let Some(template) = catalogue_match(&client.templates(source).await?, slug) {
        return Ok(template);
    }
    client
        .repository_template(&source.owner, repository_slug(slug))
        .await
}

async fn observe_with_retry(
    client: &BuilderClient,
    run_id: &str,
) -> Result<(TemplateInstallState, Vec<Value>), ClientError> {
    let mut last_error = None;
    for attempt in 0..3 {
        if attempt > 0 {
            sleep_ms(2_000).await;
        }
        match client.observe_install(run_id).await {
            Ok(events) => {
                let errors = state_validation_errors(&events);
                return Ok((records(events, run_id), errors));
            }
            Err(error) if is_network_error(&error.to_string()) && attempt < 2 => {
                last_error = Some(error)
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        ClientError::new(
            None,
            "Failed to resume template installation. Please try again.",
        )
    }))
}

fn navigate(navigator: &Navigator, path: String) {
    if let Some(external) = navigator.push(path) {
        tracing::warn!(?external, "Expected local route");
    }
}

#[component]
fn ErrorRetry(message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "builder-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
fn TemplateFailure(
    message: String,
    validation_errors: Vec<Value>,
    on_retry: EventHandler<()>,
) -> Element {
    let validation = !validation_errors.is_empty() || message.contains("validation issue");
    let title = if validation {
        "Template Installed with Warnings"
    } else {
        "Template Installation Failed"
    };
    let summary = if validation {
        message.clone()
    } else if message.contains("Invalid schema for function") {
        "There was an issue with the AI model configuration. This may be related to the selected model or AI SDK version compatibility.".into()
    } else {
        "An unexpected error occurred during template installation.".into()
    };
    rsx! {
        section { class: "builder-error template-failure", role: "alert",
            h2 { "{title}" }
            p { "{summary}" }
            if !validation {
                details {
                    summary { "Show Details" }
                    pre { "{message}" }
                }
            }
            if !validation_errors.is_empty() {
                details {
                    summary { "Show Validation Issues ({validation_errors.len()})" }
                    for (index, error) in validation_errors.iter().enumerate() {
                        div { key: "{index}", class: "template-validation-error",
                            p { "{error.get(\"type\").and_then(Value::as_str).unwrap_or(\"Validation error\")}" }
                            pre { "{error.get(\"message\").map(error_message).unwrap_or_else(|| error.to_string())}" }
                        }
                    }
                }
            }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
fn Loading() -> Element {
    rsx! { p { class: "builder-loading", role: "status", "Loading…" } }
}

pub fn templates_list(client: BuilderClient, context: ScreenContext) -> Element {
    rsx! { TemplatePage { client, context, detail: false } }
}

#[component]
fn TemplatePage(client: BuilderClient, context: ScreenContext, detail: bool) -> Element {
    let settings_client = client.clone();
    let mut settings = use_resource(move || {
        let client = settings_client.clone();
        async move { client.builder_settings().await }
    });
    match &*settings.read() {
        None => rsx! { Loading {} },
        Some(Err(error)) => rsx! {
            ErrorRetry { message: visible_error(error), on_retry: move |_| settings.restart() }
        },
        Some(Ok(settings)) => match &settings.template_source {
            None => rsx! {
                main { class: "templates-page",
                    h1 { "Templates" }
                    p { role: "status", "Templates are not configured. Set SCARLETT_TEMPLATE_OWNER and SCARLETT_TEMPLATE_CATALOGUE_URL on the server and restart it." }
                }
            },
            Some(source) if detail => rsx! { TemplateDetail { client, context, source: source.clone() } },
            Some(source) => rsx! { TemplatesList { client, source: source.clone() } },
        },
    }
}

#[component]
fn TemplatesList(client: BuilderClient, source: TemplateSource) -> Element {
    let mut search = use_signal(String::new);
    let mut tag = use_signal(String::new);
    let mut provider = use_signal(String::new);
    let mut templates = use_resource(move || {
        let client = client.clone();
        let source = source.clone();
        async move { client.templates(&source).await }
    });
    let loaded = templates.read();
    let body = match &*loaded {
        None => rsx! { Loading {} },
        Some(Err(error)) => rsx! {
            ErrorRetry { message: format!("Failed to load templates: {}", visible_error(error)), on_retry: move |_| templates.restart() }
        },
        Some(Ok(items)) => {
            let filters = Filters {
                search: search(),
                tag: tag(),
                provider: provider(),
            };
            let tags = sorted_values(
                items
                    .iter()
                    .flat_map(|template| template.tags.iter().cloned()),
            );
            let providers = sorted_values(
                items
                    .iter()
                    .flat_map(|template| template.supported_providers.iter().cloned()),
            );
            let filtered = filtered_templates(items, &filters);
            let filtered_active = !filters.search.is_empty()
                || !filters.tag.is_empty()
                || !filters.provider.is_empty();
            rsx! {
                div { class: "template-tools",
                    label { r#for: "template-search", "Search templates" }
                    input { id: "template-search", r#type: "search", placeholder: "Search templates", value: "{search}", oninput: move |event| search.set(event.value()) }
                    label { r#for: "template-tag", "Search by tag" }
                    select { id: "template-tag", value: "{tag}", onchange: move |event| tag.set(event.value()),
                        option { value: "", selected: tag().is_empty(), "Any tag" }
                        for value in tags {
                            option { key: "{value}", value: "{value}", selected: tag() == value, "{value}" }
                        }
                    }
                    label { r#for: "template-provider-filter", "Search by provider" }
                    select { id: "template-provider-filter", value: "{provider}", onchange: move |event| provider.set(event.value()),
                        option { value: "", selected: provider().is_empty(), "Any provider" }
                        for value in providers {
                            option { key: "{value}", value: "{value}", selected: provider() == value, "{value}" }
                        }
                    }
                    if filtered_active {
                        button { r#type: "button", onclick: move |_| {
                            search.set(String::new());
                            tag.set(String::new());
                            provider.set(String::new());
                        }, "Clear filters" }
                    }
                }
                if items.is_empty() {
                    section { class: "builder-empty", h2 { "No templates are available" }, p { "Check back later for new templates." } }
                } else if filtered.is_empty() {
                    section { class: "builder-empty", h2 { "No templates match your filters" } }
                } else {
                    div { class: "template-list",
                        for template in filtered {
                            article { key: "{template.slug}", class: "template-row",
                                Link { to: format!("/templates/{}", encode(&template.slug)), class: "template-row-link",
                                    if let Some(image) = &template.image_url {
                                        img { src: "{image}", alt: "", class: "template-image" }
                                    }
                                    h2 { "{template.title}" }
                                    p { "{template.description}" }
                                    ul { aria_label: "Template contents",
                                        if !template.agents.is_empty() { li { "Agents: {template.agents.len()}" } }
                                        if !template.tools.is_empty() { li { "Tools: {template.tools.len()}" } }
                                        if !template.networks.is_empty() { li { "Networks: {template.networks.len()}" } }
                                        if !template.workflows.is_empty() { li { "Workflows: {template.workflows.len()}" } }
                                        if !template.mcp.is_empty() { li { "MCP: {template.mcp.len()}" } }
                                    }
                                    p { "Providers: {template.supported_providers.join(\", \")}" }
                                }
                                a { href: "{template.github_url}", target: "_blank", rel: "noopener noreferrer", "{repo_name(&template.github_url)}" }
                            }
                        }
                    }
                }
            }
        }
    };
    rsx! {
        main { class: "templates-page",
            h1 { "Templates" }
            {body}
        }
    }
}

async fn create_run(client: &BuilderClient) -> Result<String, ClientError> {
    let run = client.create_install_run().await?;
    if run.run_id.trim().is_empty() {
        Err(ClientError::new(
            None,
            "The server did not return an installation run ID.",
        ))
    } else {
        Ok(run.run_id)
    }
}

async fn run_snapshot(client: &BuilderClient, run_id: &str) -> Result<Value, ClientError> {
    client
        .execute(RequestSpec::get(format!(
            "{}/{}",
            super::model::INSTALL_RUNS,
            encode(run_id)
        )))
        .await
}

pub fn template_detail(client: BuilderClient, context: ScreenContext) -> Element {
    let slug = context
        .template_slug
        .clone()
        .or_else(|| context.id.clone())
        .unwrap_or_default();
    let run_id = context.first("runId").unwrap_or_default().to_owned();
    let key = format!("{slug}/{run_id}");
    rsx! {
        for key in [key] {
            TemplatePage { key: "{key}", client: client.clone(), context: context.clone(), detail: true }
        }
    }
}

#[component]
fn TemplateDetail(client: BuilderClient, context: ScreenContext, source: TemplateSource) -> Element {
    let slug = context
        .template_slug
        .clone()
        .or_else(|| context.id.clone())
        .unwrap_or_default();
    let run_id = context.first("runId").unwrap_or_default().to_owned();
    let resume = context.first("resume") == Some("true");
    let saved_provider = context.first("provider").unwrap_or("openai").to_owned();
    let selected_provider = use_signal(String::new);
    let selected_model_provider = use_signal(String::new);
    let selected_model_id = use_signal(String::new);
    let mut variables = use_signal(BTreeMap::<String, String>::new);
    let errors = use_signal(BTreeSet::<String>::new);
    let mut install = use_signal(InstallView::default);
    let mut action_error = use_signal(|| None::<String>);
    let mut loaded_variables_for = use_signal(|| None::<String>);
    let mut recovery_key = use_signal(|| None::<(String, bool, String, u64)>);
    let mut local_run = use_signal(|| None::<String>);
    let mut retry = use_signal(|| 0_u64);

    let owner = source.owner.clone();
    let template_client = client.clone();
    let template_slug = slug.clone();
    let mut template = use_resource(move || {
        let client = template_client.clone();
        let slug = template_slug.clone();
        let source = source.clone();
        async move { load_template(&client, &source, &slug).await }
    });

    let env_client = client.clone();
    let environment = use_resource(move || {
        let client = env_client.clone();
        let owner = owner.clone();
        let template = template
            .read()
            .as_ref()
            .and_then(|result| result.as_ref().ok().cloned());
        retry();
        async move {
            let template =
                template.ok_or_else(|| ClientError::new(None, "Template is not loaded."))?;
            client
                .template_environment(&owner, &template_repo(&template), "main")
                .await
        }
    });

    let model_client = client.clone();
    let models = use_resource(move || {
        let client = model_client.clone();
        retry();
        async move { load_models(&client).await }
    });

    use_effect(move || {
        let key = template
            .read()
            .as_ref()
            .and_then(|result| result.as_ref().ok().map(|template| template.slug.clone()));
        if let (Some(key), Some(Ok(values))) = (key, &*environment.read()) {
            if loaded_variables_for.peek().as_deref() != Some(&key) {
                variables.set(values.clone());
                loaded_variables_for.set(Some(key));
            }
        }
    });

    let effect_client = client.clone();
    use_effect(move || {
        let current_retry = retry();
        let key = (
            run_id.clone(),
            resume,
            saved_provider.clone(),
            current_retry,
        );
        if recovery_key.peek().as_ref() == Some(&key)
            || run_id.is_empty()
            || local_run.peek().as_deref() == Some(&run_id)
        {
            return;
        }
        recovery_key.set(Some(key));
        let client = effect_client.clone();
        let run_id = run_id.clone();
        spawn(async move {
            install.write().busy = true;
            install.write().failure = None;
            install.write().success = false;
            install.write().attempted = true;
            match run_snapshot(&client, &run_id).await {
                Ok(value) => {
                    let state = snapshot_state(&value, &run_id);
                    if state.is_complete() || state.phase.as_deref() == Some("error") {
                        let validation = validation_failure(&value);
                        let mut view = install.write();
                        apply_install(
                            &mut view,
                            state,
                            validation
                                .as_ref()
                                .map(|(_, errors)| errors.clone())
                                .unwrap_or_default(),
                        );
                        if let Some((message, _)) = validation {
                            view.failure = Some(message);
                        }
                    } else if matches!(
                        state.status.as_deref(),
                        Some("pending" | "running" | "suspended")
                    ) {
                        match observe_with_retry(&client, &run_id).await {
                            Ok((state, validation_errors)) => {
                                apply_install(&mut install.write(), state, validation_errors)
                            }
                            Err(error) => {
                                install.write().busy = false;
                                install.write().failure = Some(if error.status == Some(404) {
                                    "Template installation run not found. It may have expired or been completed.".into()
                                } else {
                                    format!(
                                        "Failed to resume template installation: {}",
                                        visible_error(&error)
                                    )
                                });
                            }
                        }
                    } else {
                        install.write().failure = Some("The installation run is no longer active. Retry to check its status again.".into());
                        install.write().state = state;
                        install.write().busy = false;
                    }
                }
                Err(error) => {
                    install.write().busy = false;
                    install.write().failure = Some(format!(
                        "Failed to retrieve installation status after reload: {}",
                        visible_error(&error)
                    ));
                }
            }
        });
    });

    let current_template = template
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok().cloned());
    let current_install = install();
    let info = current_template.as_ref().map(|template| rsx! {
        section { class: "template-info",
            h2 { "{template.title}" }
            p { "{template.long_description}" }
            div { class: "template-branch-notice",
                h3 { "A new Git branch will be created" }
                p { "Branch name: " code { "{install_branch(&template.slug)}" } }
                p { "This ensures safe installation with easy rollback if needed. Your main branch remains unchanged." }
            }
            if !template.github_url.is_empty() {
                a { href: "{template.github_url}", target: "_blank", rel: "noopener noreferrer", "{repo_name(&template.github_url)}" }
            }
            dl {
                div { dt { "Tools" } dd { "{display_values(&template.tools)}" } }
                div { dt { "Agents" } dd { "{display_values(&template.agents)}" } }
                div { dt { "Workflows" } dd { "{display_values(&template.workflows)}" } }
                div { dt { "Providers" } dd { "{display_values(&template.supported_providers)}" } }
                div { dt { "Tags" } dd { "{display_values(&template.tags)}" } }
            }
        }
    });

    rsx! {
        main { class: "template-page",
            Link { to: "/templates", "Templates" }
            h1 { "{slug}" }
            match &*template.read() {
                None => rsx! { Loading {} },
                Some(Err(error)) => rsx! {
                    ErrorRetry { message: format!("Failed to load template: {}", visible_error(error)), on_retry: move |_| template.restart() }
                },
                Some(Ok(_)) => rsx! {
                    {info}
                    if current_install.busy {
                        section { class: "template-installation", role: "status",
                            h2 { "{phase_message(&current_install.state, current_template.as_ref().map(|template| template.title.as_str()).unwrap_or(&slug))}" }
                            if let Some(run_id) = &current_install.state.run_id { p { "Run ID: {run_id}" } }
                            if let Some(step) = &current_install.state.current_step { p { "Current step: {step}" } }
                            if !current_install.state.completed_steps.is_empty() { p { "Completed steps: {current_install.state.completed_steps.join(\", \")}" } }
                            if !current_install.state.failed_steps.is_empty() { p { "Failed steps: {current_install.state.failed_steps.join(\", \")}" } }
                        }
                    }
                    if current_install.success {
                        section { class: "template-success", role: "status",
                            h2 { "Done!" }
                            p { "The {current_template.as_ref().map(|template| template.title.as_str()).unwrap_or(&slug)} template has been successfully installed." }
                        }
                    }
                    if let Some(message) = &current_install.failure {
                        TemplateFailure {
                            message: message.clone(),
                            validation_errors: current_install.validation_errors.clone(),
                            on_retry: move |_| {
                                action_error.set(None);
                                if resumable_run(&current_install.state).is_some() {
                                    install.write().failure = None;
                                    install.write().validation_errors.clear();
                                    local_run.set(None);
                                    recovery_key.set(None);
                                    retry += 1;
                                } else {
                                    install.set(InstallView::default());
                                }
                            },
                        }
                    }
                    if let Some(message) = action_error() {
                        div { class: "builder-error", role: "alert", p { "{message}" } }
                    }
                    if !current_install.busy && !current_install.success && !current_install.attempted && current_install.failure.is_none() && action_error.peek().is_none() {
                        if let Some(template) = &current_template {
                            TemplateForm {
                                template: template.clone(),
                                client: client.clone(),
                                models: models.read().as_ref().and_then(|result| result.as_ref().ok().cloned()),
                                models_loading: models.read().is_none(),
                                models_error: models.read().as_ref().and_then(|result| result.as_ref().err().cloned()),
                                environment_loading: environment.read().is_none(),
                                environment_error: environment.read().as_ref().and_then(|result| result.as_ref().err().cloned()),
                                selected_provider,
                                selected_model_provider,
                                selected_model_id,
                                variables,
                                errors,
                                install,
                                local_run,
                                action_error,
                                retry,
                            }
                        }
                    }
                }
            }
        }
    }
}

fn display_values(values: &[String]) -> String {
    if values.is_empty() {
        "n/a".into()
    } else {
        values.join(", ")
    }
}

#[component]
fn TemplateForm(
    template: Template,
    client: BuilderClient,
    models: Option<ModelList>,
    models_loading: bool,
    models_error: Option<ClientError>,
    environment_loading: bool,
    environment_error: Option<ClientError>,
    mut selected_provider: Signal<String>,
    mut selected_model_provider: Signal<String>,
    mut selected_model_id: Signal<String>,
    mut variables: Signal<BTreeMap<String, String>>,
    mut errors: Signal<BTreeSet<String>>,
    mut install: Signal<InstallView>,
    mut local_run: Signal<Option<String>>,
    action_error: Signal<Option<String>>,
    retry: Signal<u64>,
) -> Element {
    let navigator = use_navigator();
    let providers = models
        .as_ref()
        .map(|models| models.providers.clone())
        .unwrap_or_default();
    let current_variables = variables();
    let current_errors = errors();
    let model_ready = !selected_model_provider().is_empty() && !selected_model_id().is_empty();
    let can_install = !selected_provider().is_empty()
        && model_ready
        && current_errors.is_empty()
        && !environment_loading
        && environment_error.is_none()
        && models_error.is_none();

    let submit = move |_| {
        let missing = missing_variables(&variables.peek());
        if !missing.is_empty() {
            errors.set(missing.into_iter().collect());
            return;
        }
        if selected_provider.peek().is_empty()
            || selected_model_provider.peek().is_empty()
            || selected_model_id.peek().is_empty()
        {
            action_error.set(Some(
                "Select a template provider and an AI model before installing.".into(),
            ));
            return;
        }
        let client = client.clone();
        let template = template.clone();
        let navigator = navigator.clone();
        let values = variables.peek().clone();
        let provider = selected_provider.peek().clone();
        let model_provider = selected_model_provider.peek().clone();
        let model_id = selected_model_id.peek().clone();
        spawn(async move {
            install.write().busy = true;
            install.write().failure = None;
            install.write().success = false;
            install.write().attempted = true;
            install.write().state = TemplateInstallState::default();
            install.write().validation_errors.clear();
            action_error.set(None);
            match create_run(&client).await {
                Ok(run_id) => {
                    install.write().state.run_id = Some(run_id.clone());
                    local_run.set(Some(run_id.clone()));
                    navigate(&navigator, install_url(&template.slug, &run_id, &provider));
                    let input = install_input(&template, values, &model_provider, &model_id);
                    match client.stream_install(&run_id, input).await {
                        Ok(events) => {
                            let validation_errors = state_validation_errors(&events);
                            apply_install(
                                &mut install.write(),
                                records(events, &run_id),
                                validation_errors,
                            );
                        }
                        Err(error) => {
                            install.write().busy = false;
                            let message = if is_network_error(&error.to_string()) {
                                network_install_error(Some(&run_id))
                            } else {
                                visible_error(&error)
                            };
                            install.write().failure = Some(message);
                        }
                    }
                }
                Err(error) => {
                    install.write().busy = false;
                    install.write().failure = Some(visible_error(&error));
                }
            }
        });
    };

    rsx! {
        section { class: "template-form",
            h2 { "Install Template" }
            label { r#for: "template-provider", "Template AI Model Provider" }
            select { id: "template-provider", value: "{selected_provider}", onchange: move |event| selected_provider.set(event.value()),
                option { value: "", selected: selected_provider().is_empty(), "Select" }
                for (value, label) in PROVIDERS {
                    option { key: "{value}", value: "{value}", selected: selected_provider() == value, "{label}" }
                }
            }
            if !selected_provider().is_empty() {
                if !current_variables.is_empty() {
                h3 { "Set required Environmental Variables" }
                if environment_loading {
                    p { role: "status", "Loading variables…" }
                } else {
                    for (key, value) in current_variables.iter().map(|(key, value)| (key.clone(), value.clone())).collect::<Vec<_>>() {
                        div { key: "{key}", class: "template-variable",
                            label { r#for: "env-{key}", "{key}" }
                            input { id: "env-{key}", name: "{key}", value: "{value}", autocomplete: "off", oninput: move |event| {
                                let value = event.value();
                                variables.write().insert(key.clone(), value.clone());
                                if value.trim().is_empty() {
                                    errors.write().insert(key.clone());
                                } else {
                                    errors.write().remove(&key);
                                }
                            } }
                            if current_errors.contains(&key) { p { role: "alert", "Value is required." } }
                        }
                    }
                }
                }
            }
            if !selected_provider().is_empty() {
                h3 { "Set AI Model for Template Installation" }
                p { "This model will be used by the workflow to process and install the template" }
                if models_loading {
                    p { role: "status", "Loading models…" }
                } else if providers.is_empty() && models_error.is_none() {
                    p { role: "status", "No AI models are available." }
                } else if models_error.is_none() {
                    label { r#for: "template-model-provider", "Model provider" }
                    select { id: "template-model-provider", value: "{selected_model_provider}", onchange: move |event| {
                        let provider = event.value();
                        selected_model_provider.set(provider);
                        selected_model_id.set(String::new());
                    },
                        option { value: "", selected: selected_model_provider().is_empty(), "Select" }
                        for provider in providers.iter() {
                            option { key: "{provider.id}", value: "{provider.id}", selected: selected_model_provider() == provider.id, "{provider.name}" }
                        }
                    }
                    label { r#for: "template-model", "Model" }
                    select { id: "template-model", value: "{selected_model_id}", onchange: move |event| selected_model_id.set(event.value()),
                        option { value: "", selected: selected_model_id().is_empty(), "Select" }
                        for provider in providers.iter().filter(|provider| provider.id == selected_model_provider()) {
                            for model in provider.models.iter() {
                                option { key: "{model}", value: "{model}", selected: selected_model_id() == *model, "{model}" }
                            }
                        }
                    }
                }
            }
            if let Some(error) = environment_error {
                ErrorRetry { message: format!("Failed to load environment variables: {}", visible_error(&error)), on_retry: move |_| retry += 1 }
            }
            if let Some(error) = models_error {
                ErrorRetry { message: format!("Failed to load AI models: {}", visible_error(&error)), on_retry: move |_| retry += 1 }
            }
            if !selected_provider().is_empty() && !environment_loading {
                button { r#type: "button", disabled: !can_install || install.peek().busy, onclick: submit, "Install" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn template(slug: &str, title: &str, tags: &[&str], providers: &[&str]) -> Template {
        Template {
            slug: slug.into(),
            title: title.into(),
            description: "A workflow template".into(),
            tags: tags.iter().map(|value| (*value).into()).collect(),
            supported_providers: providers.iter().map(|value| (*value).into()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn filters_search_case_insensitively_and_by_tag_and_provider() {
        let templates = vec![
            template("one", "Customer Support", &["support"], &["openai"]),
            template("two", "Data Pipeline", &["data"], &["anthropic"]),
        ];
        let filters = Filters {
            search: "CUSTOMER".into(),
            tag: "support".into(),
            provider: "openai".into(),
        };
        let result = filtered_templates(&templates, &filters);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].slug, "one");
        assert!(
            filtered_templates(
                &templates,
                &Filters {
                    tag: "missing".into(),
                    ..Default::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn catalogue_lookup_accepts_prefixed_slugs_and_names_the_repository() {
        let templates = vec![template("one", "One", &[], &[])];
        assert_eq!(
            catalogue_match(&templates, "one").map(|found| found.slug),
            Some("one".into())
        );
        assert_eq!(
            catalogue_match(&templates, "template-one").map(|found| found.slug),
            Some("one".into())
        );
        assert!(catalogue_match(&templates, "missing").is_none());
        assert_eq!(repository_slug("template-one"), "one");
        assert_eq!(repository_slug("plain"), "plain");
    }

    #[test]
    fn repository_names_come_from_the_template_url() {
        let mut linked = template("one", "One", &[], &[]);
        linked.github_url = "https://github.com/example-org/template-one/".into();
        assert_eq!(template_repo(&linked), "template-one");
        let unlinked = template("one", "One", &[], &[]);
        assert_eq!(template_repo(&unlinked), "template-one");
        assert_eq!(repo_name("https://github.com/o/r"), "r");
        assert_eq!(repo_name(""), "");
    }

    #[test]
    fn install_context_uses_selected_model_without_wrapper() {
        let mut item = template("one", "One", &[], &[]);
        item.github_url = "https://github.com/team-42/template-one".into();
        let input = install_input(
            &item,
            BTreeMap::from([("KEY".into(), "value".into())]),
            "openai",
            "gpt-test",
        );
        let value = serde_json::to_value(input).unwrap();
        assert_eq!(
            value["requestContext"],
            json!({ "selectedModel": { "provider": "openai", "modelId": "gpt-test" } })
        );
        assert_eq!(value["inputData"]["ref"], "main");
        assert_eq!(value["inputData"]["repo"], "https://github.com/team-42/template-one");
        assert_eq!(value["inputData"]["variables"], json!({ "KEY": "value" }));
    }

    #[test]
    fn snapshot_distinguishes_success_failure_and_running() {
        let success = snapshot_state(
            &json!({ "snapshot": { "status": "success", "result": { "success": true } } }),
            "run-1",
        );
        assert!(success.is_complete());
        let failure = snapshot_state(
            &json!({ "snapshot": { "result": { "success": false, "error": "Conflict" } } }),
            "run-1",
        );
        assert_eq!(failure.phase.as_deref(), Some("error"));
        assert_eq!(failure.error.as_deref(), Some("Conflict"));
        let running = snapshot_state(
            &json!({ "snapshot": { "status": "running", "result": null } }),
            "run-1",
        );
        assert!(!running.is_complete());
        assert_eq!(running.status.as_deref(), Some("running"));
        let failed = snapshot_state(
            &json!({ "snapshot": { "status": "failed", "error": "Conflict" } }),
            "run-1",
        );
        assert_eq!(failed.phase.as_deref(), Some("error"));
        assert_eq!(failed.error.as_deref(), Some("Conflict"));
    }

    #[test]
    fn validation_failure_reports_unresolved_issues() {
        let run = json!({ "snapshot": { "result": { "validationResults": { "valid": false, "remainingErrors": 2, "errors": [{ "type": "typescript", "message": "bad type" }] } } } });
        let (message, errors) = validation_failure(&run).unwrap();
        assert!(message.contains("2 validation issues"));
        assert_eq!(errors.len(), 1);
        assert!(validation_failure(&json!({})).is_none());
    }

    #[test]
    fn records_keep_real_failure_and_reject_empty_success() {
        let failed = records(
            vec![StreamEvent::Data(
                json!({ "type": "error", "payload": { "error": "HTTP 409" } }),
            )],
            "run-1",
        );
        assert_eq!(failed.phase.as_deref(), Some("error"));
        assert_eq!(failed.error.as_deref(), Some("HTTP 409"));
        assert!(!failed.is_complete());
        assert!(!records(Vec::new(), "run-1").is_complete());
        let canceled = records(
            vec![StreamEvent::Data(
                json!({ "type": "workflow-finish", "payload": { "workflowStatus": "canceled" } }),
            )],
            "run-1",
        );
        assert_eq!(
            terminal_failure(&canceled).as_deref(),
            Some("Template installation was canceled.")
        );
        let mut view = InstallView::default();
        apply_install(&mut view, records(Vec::new(), "run-1"), Vec::new());
        assert!(view.attempted);
        assert!(!view.success);
        assert_eq!(
            view.failure.as_deref(),
            Some("Template installation did not complete.")
        );
        assert_eq!(resumable_run(&view.state), Some("run-1"));
        let mut done = InstallView::default();
        apply_install(
            &mut done,
            records(
                vec![StreamEvent::Data(
                    json!({ "type": "workflow-finish", "payload": { "workflowStatus": "success" } }),
                )],
                "run-1",
            ),
            Vec::new(),
        );
        assert!(done.success);
        assert!(done.failure.is_none());
        assert_eq!(resumable_run(&done.state), None);
    }
}

fn phase_message(state: &TemplateInstallState, name: &str) -> String {
    match state.phase.as_deref() {
        Some("initializing") => "Preparing template installation...".into(),
        Some("processing") | Some("running") => format!("Installing {name} template"),
        Some("completed") => "Template installation completed!".into(),
        Some("error") => "Template installation failed".into(),
        _ => "Installing template...".into(),
    }
}
