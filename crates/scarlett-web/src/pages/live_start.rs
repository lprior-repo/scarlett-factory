use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

use super::super::routes::Route;
use crate::api;
use crate::screens::runs::client::{
    Api as RunsApi, ApiError, RequestMethod, RequestSpec, ResponseSpec,
};
use crate::screens::runs::common::{Empty, Failure, Loading};
use crate::screens::runs::model::Run;

const PAGE_SIZE: usize = 50;
const MAX_WORKFLOWS: usize = 200;
const MAX_TITLE_CHARS: usize = 100;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WorkflowListItem {
    name: String,
    slug: String,
    filename: String,
    #[serde(default)]
    workflow_version_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WorkflowPage {
    data: Vec<WorkflowListItem>,
    pagination: WorkflowPagination,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WorkflowPagination {
    #[serde(default)]
    has_more: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WorkflowDetail {
    name: String,
    slug: String,
    #[serde(default)]
    description: String,
    filename: String,
    #[serde(default)]
    workflow_version_id: String,
    #[serde(default)]
    settings: Value,
    #[serde(default)]
    graph: String,
}

#[derive(Clone, Debug, Deserialize)]
struct WorkflowRunsPage {
    data: Vec<Run>,
    meta: WorkflowRunsMeta,
}

#[derive(Clone, Debug, Deserialize)]
struct WorkflowRunsMeta {
    #[serde(default)]
    has_more: bool,
}

#[derive(Clone, Debug)]
enum LoadState {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubmitState {
    Idle,
    Pending,
    Rejected,
    Unknown,
}

#[derive(Clone, Debug)]
struct SubmitOutcome {
    state: SubmitState,
    message: Option<String>,
}

async fn json_request<T: for<'de> Deserialize<'de>>(
    api: &RunsApi,
    request: RequestSpec,
) -> Result<T, ApiError> {
    let response = api.transport().execute(request).await?;
    decode_response(response)
}

fn decode_response<T: for<'de> Deserialize<'de>>(
    response: ResponseSpec,
) -> Result<T, ApiError> {
    if !(200..300).contains(&response.status) {
        return Err(decode_error(&response));
    }
    serde_json::from_str(&response.body)
        .map_err(|error| ApiError::transport(format!("Invalid Factory response: {error}")))
}

fn decode_error(response: &ResponseSpec) -> ApiError {
    let parsed = serde_json::from_str::<Value>(&response.body).ok();
    let message = parsed
        .as_ref()
        .and_then(|body| {
            body.get("errors")
                .and_then(Value::as_array)
                .and_then(|errors| errors.first())
        })
        .and_then(|error| error.get("detail").or_else(|| error.get("message")))
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("message").and_then(Value::as_str))
        })
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("error").and_then(Value::as_str))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Request failed with status {}.", response.status));
    ApiError::http(response.status, message)
}

fn workflow_path(name: &str) -> String {
    format!("/api/v1/workflows/{}", api::encode(name))
}

fn workflow_runs_path(name: &str, offset: usize) -> String {
    format!(
        "{}/runs?page[limit]={PAGE_SIZE}&page[offset]={offset}",
        workflow_path(name)
    )
}

async fn load_workflows(project: &str) -> Result<Vec<WorkflowListItem>, ApiError> {
    let api = RunsApi::http();
    let mut items = Vec::new();
    let mut offset = 0usize;
    loop {
        if items.len() >= MAX_WORKFLOWS {
            break;
        }
        let limit = PAGE_SIZE.min(MAX_WORKFLOWS - items.len());
        let path = format!(
            "/api/v1/workflows?page[limit]={limit}&page[offset]={offset}"
        );
        let page: WorkflowPage =
            json_request(&api, RequestSpec::new(RequestMethod::Get, path, project)).await?;
        let count = page.data.len();
        items.extend(page.data);
        if !page.pagination.has_more || count == 0 {
            break;
        }
        offset += count;
    }
    Ok(items)
}

async fn load_workflow(project: &str, name: &str) -> Result<WorkflowDetail, ApiError> {
    json_request(
        &RunsApi::http(),
        RequestSpec::new(RequestMethod::Get, workflow_path(name), project),
    )
    .await
}

async fn load_workflow_runs(
    project: &str,
    name: &str,
    offset: usize,
) -> Result<WorkflowRunsPage, ApiError> {
    json_request(
        &RunsApi::http(),
        RequestSpec::new(
            RequestMethod::Get,
            workflow_runs_path(name, offset),
            project,
        ),
    )
    .await
}

fn input_value(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|error| format!("Invalid JSON input: {error}"))?;
    let Value::Object(entries) = value else {
        return Err("Run inputs must be a JSON object.".to_owned());
    };
    for (key, value) in &entries {
        if !matches!(
            value,
            Value::String(_) | Value::Number(_) | Value::Bool(_)
        ) {
            return Err(format!(
                "Input `{key}` must be a string, number, or boolean."
            ));
        }
    }
    Ok(Value::Object(entries))
}

fn title_value(text: &str) -> Result<Option<String>, String> {
    let title = text.trim();
    if title.is_empty() {
        return Ok(None);
    }
    if title.chars().count() > MAX_TITLE_CHARS || title.chars().any(char::is_control) {
        return Err(format!(
            "Run title must be at most {MAX_TITLE_CHARS} characters with no control characters."
        ));
    }
    Ok(Some(title.to_owned()))
}

fn intent_body(
    version_id: &str,
    inputs: Value,
    title: Option<String>,
    goal: Option<String>,
) -> Value {
    let args = json!({ "inputs": inputs, "labels": {} });
    let mut body = json!({
        "workflow_version_id": version_id,
        "target": { "kind": "none" },
        "args": args,
    });
    if let Some(title) = title {
        body["title"] = json!(title);
    }
    if let Some(goal) = goal {
        body["goal"] = json!(goal);
    }
    body
}

async fn submit_run(
    project: &str,
    body: Value,
) -> Result<Run, ApiError> {
    json_request(
        &RunsApi::http(),
        RequestSpec {
            method: RequestMethod::Post,
            url: "/api/v1/runs".to_owned(),
            project: project.to_owned(),
            accept: "application/json".to_owned(),
            body: Some(body),
        },
    )
    .await
}

fn submit_message(error: &ApiError) -> SubmitOutcome {
    match error.status {
        Some(400 | 401 | 403 | 404 | 409 | 413 | 422) => SubmitOutcome {
            state: SubmitState::Rejected,
            message: Some(error.message.clone()),
        },
        _ => SubmitOutcome {
            state: SubmitState::Unknown,
            message: Some(error.message.clone()),
        },
    }
}

fn run_link(project: &str, run_id: &str) -> Route {
    Route::RunDetail {
        project_id: project.to_owned(),
        run_id: run_id.to_owned(),
        query: String::new(),
    }
}

#[component]
fn WorkflowList(
    project_id: String,
    workflows: Vec<WorkflowListItem>,
    selected: Option<String>,
) -> Element {
    rsx! {
        nav { aria_label: "Workflows", class: "live-start-workflows",
            h2 { "Workflows" }
            if workflows.is_empty() {
                Empty {
                    title: "No workflows",
                    description: "Register a workflow version to make it available here.",
                }
            } else {
                ul {
                    for workflow in workflows.iter() {
                        li { key: "{workflow.slug}",
                            Link {
                                to: Route::Start {
                                    project_id: project_id.clone(),
                                    workflow_id: Some(workflow.slug.clone()),
                                },
                                class: if selected.as_deref() == Some(workflow.slug.as_str()) {
                                    "live-start-workflow selected"
                                } else {
                                    "live-start-workflow"
                                },
                                aria_current: (selected.as_deref() == Some(workflow.slug.as_str()))
                                    .then_some("page"),
                                "{workflow.name}"
                            }
                            span { class: "live-start-workflow-file", "{workflow.filename}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn StartForm(
    project_id: String,
    workflow: WorkflowDetail,
) -> Element {
    let version_id = workflow.workflow_version_id.clone();
    let mut title = use_signal(String::new);
    let mut goal = use_signal(String::new);
    let mut inputs = use_signal(|| "{}".to_owned());
    let mut outcome = use_signal(|| None::<SubmitOutcome>);
    let mut validation = use_signal(|| None::<String>);
    let navigator = use_navigator();

    let has_version = !version_id.is_empty();

    rsx! {
        section { class: "live-start-form", aria_label: "Start a run",
            h2 { "Start {workflow.name}" }
            if !workflow.description.is_empty() {
                p { "{workflow.description}" }
            }
            p { class: "live-start-file", "Source: {workflow.filename}" }
            if !has_version {
                Empty {
                    title: "No workflow version",
                    description: "This workflow has no registered version that can be started.",
                }
            } else {
                form {
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        if outcome.peek().as_ref().is_some_and(|value| {
                            value.state == SubmitState::Pending
                        }) {
                            return;
                        }
                        let version = version_id.clone();
                        let inputs_value = match input_value(&inputs.peek()) {
                            Ok(value) => value,
                            Err(message) => {
                                validation.set(Some(message));
                                return;
                            }
                        };
                        let title_value = match title_value(&title.peek()) {
                            Ok(value) => value,
                            Err(message) => {
                                validation.set(Some(message));
                                return;
                            }
                        };
                        validation.set(None);
                        let goal_text = goal.peek().trim().to_owned();
                        let goal_value = (!goal_text.is_empty()).then_some(goal_text);
                        let body = intent_body(&version, inputs_value, title_value, goal_value);
                        let project = project_id.clone();
                        outcome.set(Some(SubmitOutcome {
                            state: SubmitState::Pending,
                            message: None,
                        }));
                        spawn(async move {
                            match submit_run(&project, body).await {
                                Ok(run) => {
                                    navigator.push(run_link(&project, &run.id));
                                }
                                Err(error) => {
                                    outcome.set(Some(submit_message(&error)));
                                }
                            }
                        });
                    },
                    label { r#for: "live-start-title", "Run title (optional)" }
                    input {
                        id: "live-start-title",
                        r#type: "text",
                        maxlength: MAX_TITLE_CHARS,
                        value: "{title}",
                        oninput: move |event| title.set(event.value()),
                    }
                    label { r#for: "live-start-goal", "Goal (optional)" }
                    textarea {
                        id: "live-start-goal",
                        rows: 3,
                        value: "{goal}",
                        oninput: move |event| goal.set(event.value()),
                    }
                    label { r#for: "live-start-inputs", "JSON inputs" }
                    textarea {
                        id: "live-start-inputs",
                        rows: 6,
                        value: "{inputs}",
                        oninput: move |event| inputs.set(event.value()),
                    }
                    if let Some(message) = validation() {
                        p { role: "alert", class: "live-start-validation", "{message}" }
                    }
                    button {
                        r#type: "submit",
                        disabled: !has_version
                            || outcome().as_ref().is_some_and(|value| {
                                value.state == SubmitState::Pending
                            }),
                        if outcome().as_ref().is_some_and(|value| {
                            value.state == SubmitState::Pending
                        }) {
                            "Starting…"
                        } else {
                            "Start run"
                        }
                    }
                }
            }
            if let Some(result) = outcome() {
                match result.state {
                    SubmitState::Pending => rsx! {
                        p { role: "status", "Submitting run…" }
                    },
                    SubmitState::Rejected => rsx! {
                        p { role: "alert", class: "live-start-error",
                            "Start was rejected. "
                            if let Some(message) = result.message {
                                "{message}"
                            }
                        }
                    },
                    SubmitState::Unknown => rsx! {
                        p { role: "alert", class: "live-start-error",
                            "Could not confirm whether the run was accepted. Refresh the workflow runs before retrying so a duplicate is not created. "
                            if let Some(message) = result.message {
                                "{message}"
                            }
                        }
                    },
                    SubmitState::Idle => rsx! {},
                }
            }
        }
    }
}

#[component]
fn WorkflowRuns(project_id: String, name: String) -> Element {
    let mut state = use_signal(|| LoadState::Loading);
    let mut runs = use_signal(Vec::<Run>::new);
    let mut has_more = use_signal(|| false);
    let mut offset = use_signal(|| 0usize);

    let effect_project = project_id.clone();
    let effect_name = name.clone();
    use_effect(move || {
        let project = effect_project.clone();
        let name = effect_name.clone();
        spawn(async move {
            match load_workflow_runs(&project, &name, 0).await {
                Ok(page) => {
                    offset.set(page.data.len());
                    has_more.set(page.meta.has_more);
                    runs.set(page.data);
                    state.set(LoadState::Ready);
                }
                Err(error) => state.set(LoadState::Failed(error.message)),
            }
        });
    });

    rsx! {
        section { class: "live-start-runs", aria_label: "Recent runs",
            h2 { "Recent runs" }
            match state() {
                LoadState::Loading => rsx! { Loading { label: "Loading runs…" } },
                LoadState::Failed(message) => rsx! {
                    Failure {
                        title: "Could not load runs",
                        message,
                        on_retry: move |_| {
                            state.set(LoadState::Loading);
                            let project = project_id.clone();
                            let name = name.clone();
                            spawn(async move {
                                match load_workflow_runs(&project, &name, 0).await {
                                    Ok(page) => {
                                        offset.set(page.data.len());
                                        has_more.set(page.meta.has_more);
                                        runs.set(page.data);
                                        state.set(LoadState::Ready);
                                    }
                                    Err(error) => state.set(LoadState::Failed(error.message)),
                                }
                            });
                        },
                    }
                },
                LoadState::Ready => rsx! {
                    if runs().is_empty() {
                        Empty {
                            title: "No runs",
                            description: "This workflow has not been started yet.",
                        }
                    } else {
                        ul {
                            for run in runs().iter() {
                                li { key: "{run.id}",
                                    Link { to: run_link(&project_id, &run.id),
                                        "{run.title}"
                                    }
                                    span { " {run.status()}" }
                                }
                            }
                        }
                        if has_more() {
                            button {
                                r#type: "button",
                                onclick: move |_| {
                                    let project = project_id.clone();
                                    let name = name.clone();
                                    let next = offset();
                                    spawn(async move {
                                        if let Ok(page) =
                                            load_workflow_runs(&project, &name, next).await
                                        {
                                            offset.set(next + page.data.len());
                                            has_more.set(page.meta.has_more);
                                            runs.write().extend(page.data);
                                        }
                                    });
                                },
                                "Load more"
                            }
                        }
                    }
                },
            }
        }
    }
}

#[component]
pub(super) fn Start(project_id: String, workflow_id: Option<String>) -> Element {
    let mut workflows_state = use_signal(|| LoadState::Loading);
    let mut workflows = use_signal(Vec::<WorkflowListItem>::new);
    let mut detail_state = use_signal(|| LoadState::Loading);
    let mut detail = use_signal(|| None::<WorkflowDetail>);

    let list_project = project_id.clone();
    use_effect(move || {
        let project = list_project.clone();
        spawn(async move {
            match load_workflows(&project).await {
                Ok(items) => {
                    workflows.set(items);
                    workflows_state.set(LoadState::Ready);
                }
                Err(error) => workflows_state.set(LoadState::Failed(error.message)),
            }
        });
    });

    let detail_project = project_id.clone();
    let detail_workflow = workflow_id.clone();
    use_effect(move || {
        let project = detail_project.clone();
        let selected = detail_workflow.clone();
        detail_state.set(LoadState::Loading);
        detail.set(None);
        let Some(name) = selected else {
            return;
        };
        spawn(async move {
            match load_workflow(&project, &name).await {
                Ok(workflow) => {
                    detail.set(Some(workflow));
                    detail_state.set(LoadState::Ready);
                }
                Err(error) => detail_state.set(LoadState::Failed(error.message)),
            }
        });
    });

    let detail_section = match workflow_id.clone() {
        Some(name) => match detail_state() {
            LoadState::Loading => rsx! { Loading { label: "Loading workflow…" } },
            LoadState::Failed(message) => rsx! {
                p { role: "alert", "Could not load workflow {name}: {message}" }
            },
            LoadState::Ready => rsx! {
                if let Some(workflow) = detail() {
                    StartForm {
                        key: "{workflow.slug}",
                        project_id: project_id.clone(),
                        workflow,
                    }
                    WorkflowRuns { project_id: project_id.clone(), name }
                }
            },
        },
        None => rsx! {
            p { class: "live-start-hint", "Select a workflow to configure and start a run." }
        },
    };

    rsx! {
        div { class: "live-start",
            h1 { "Start a run" }
            match workflows_state() {
                LoadState::Loading => rsx! { Loading { label: "Loading workflows…" } },
                LoadState::Failed(message) => rsx! {
                    p { role: "alert", "Could not load workflows: {message}" }
                },
                LoadState::Ready => rsx! {
                    WorkflowList {
                        project_id: project_id.clone(),
                        workflows: workflows(),
                        selected: workflow_id.clone(),
                    }
                },
            }
            {detail_section}
        }
    }
}

const PROTOTYPE_ENTRYPOINT: &str = "workflow.yaml";
const PROTOTYPE_SOURCE: &str = "version: scarlett/v1\nname: prototype\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n";

#[derive(Clone, Debug, Deserialize)]
struct CreatedVersion {
    workflow_version_id: String,
}

async fn register_version(project: &str, source: &str) -> Result<CreatedVersion, ApiError> {
    let body = json!({
        "entrypoint": PROTOTYPE_ENTRYPOINT,
        "files": { (PROTOTYPE_ENTRYPOINT): source },
        "workflow_dependencies": {},
    });
    json_request(
        &RunsApi::http(),
        RequestSpec {
            method: RequestMethod::Post,
            url: "/api/v1/workflow-versions".to_owned(),
            project: project.to_owned(),
            accept: "application/json".to_owned(),
            body: Some(body),
        },
    )
    .await
}

#[component]
pub(super) fn StartPrototype(project_id: String) -> Element {
    let mut source = use_signal(|| PROTOTYPE_SOURCE.to_owned());
    let mut title = use_signal(String::new);
    let mut goal = use_signal(String::new);
    let mut inputs = use_signal(|| "{}".to_owned());
    let mut outcome = use_signal(|| None::<SubmitOutcome>);
    let mut validation = use_signal(|| None::<String>);
    let navigator = use_navigator();

    rsx! {
        div { class: "live-start",
            h1 { "Start a prototype run" }
            p { class: "live-start-hint",
                "Register this workflow version and start a run from it."
            }
            form {
                class: "live-start-form",
                aria_label: "Author and start a prototype workflow",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if outcome.peek().as_ref().is_some_and(|value| {
                        value.state == SubmitState::Pending
                    }) {
                        return;
                    }
                    let source_text = source.peek().clone();
                    if source_text.trim().is_empty() {
                        validation.set(Some("Workflow source is required.".to_owned()));
                        return;
                    }
                    let inputs_value = match input_value(&inputs.peek()) {
                        Ok(value) => value,
                        Err(message) => {
                            validation.set(Some(message));
                            return;
                        }
                    };
                    let title_value = match title_value(&title.peek()) {
                        Ok(value) => value,
                        Err(message) => {
                            validation.set(Some(message));
                            return;
                        }
                    };
                    validation.set(None);
                    let goal_text = goal.peek().trim().to_owned();
                    let goal_value = (!goal_text.is_empty()).then_some(goal_text);
                    let project = project_id.clone();
                    outcome.set(Some(SubmitOutcome {
                        state: SubmitState::Pending,
                        message: None,
                    }));
                    spawn(async move {
                        let result = async {
                            let created = register_version(&project, &source_text).await?;
                            let body = intent_body(
                                &created.workflow_version_id,
                                inputs_value,
                                title_value,
                                goal_value,
                            );
                            submit_run(&project, body).await
                        }
                        .await;
                        match result {
                            Ok(run) => {
                                navigator.push(run_link(&project, &run.id));
                            }
                            Err(error) => {
                                outcome.set(Some(submit_message(&error)));
                            }
                        }
                    });
                },
                label { r#for: "live-prototype-source", "Workflow source (scarlett/v1 YAML)" }
                textarea {
                    id: "live-prototype-source",
                    rows: 12,
                    value: "{source}",
                    oninput: move |event| source.set(event.value()),
                }
                label { r#for: "live-prototype-title", "Run title (optional)" }
                input {
                    id: "live-prototype-title",
                    r#type: "text",
                    maxlength: MAX_TITLE_CHARS,
                    value: "{title}",
                    oninput: move |event| title.set(event.value()),
                }
                label { r#for: "live-prototype-goal", "Goal (optional)" }
                textarea {
                    id: "live-prototype-goal",
                    rows: 3,
                    value: "{goal}",
                    oninput: move |event| goal.set(event.value()),
                }
                label { r#for: "live-prototype-inputs", "JSON inputs" }
                textarea {
                    id: "live-prototype-inputs",
                    rows: 6,
                    value: "{inputs}",
                    oninput: move |event| inputs.set(event.value()),
                }
                if let Some(message) = validation() {
                    p { role: "alert", class: "live-start-validation", "{message}" }
                }
                button {
                    r#type: "submit",
                    disabled: outcome().as_ref().is_some_and(|value| {
                        value.state == SubmitState::Pending
                    }),
                    if outcome().as_ref().is_some_and(|value| {
                        value.state == SubmitState::Pending
                    }) {
                        "Registering and starting…"
                    } else {
                        "Register version and start run"
                    }
                }
            }
            if let Some(result) = outcome() {
                match result.state {
                    SubmitState::Pending => rsx! {
                        p { role: "status", "Registering workflow version and submitting run…" }
                    },
                    SubmitState::Rejected => rsx! {
                        p { role: "alert", class: "live-start-error",
                            "Start was rejected. "
                            if let Some(message) = result.message {
                                "{message}"
                            }
                        }
                    },
                    SubmitState::Unknown => rsx! {
                        p { role: "alert", class: "live-start-error",
                            "Could not confirm whether the run was accepted. Refresh the workflow runs before retrying so a duplicate is not created. "
                            if let Some(message) = result.message {
                                "{message}"
                            }
                        }
                    },
                    SubmitState::Idle => rsx! {},
                }
            }
        }
    }
}
