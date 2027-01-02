use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::actions::{self, Action};
use super::reads::{WORKFLOWS, WorkflowSegment};
use super::{RunMonitor, run_route, runs_route, workflows_route};
use crate::api::{ApiError, get};
use crate::view::{CodeView, JsonEditor};
use crate::{routes::Route, shell::ErrorNotice};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    name: String,
    description: Option<String>,
    origin: String,
    is_processor_workflow: Option<bool>,
    step_graph: Option<Value>,
    steps: Option<Value>,
    input_schema: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredDefinition {
    id: WorkflowSegment,
    input_schema: Option<Value>,
    graph: Option<Value>,
}

async fn load_definition(id: &WorkflowSegment) -> Result<Definition, String> {
    let mut definition: Definition = get(&format!("{WORKFLOWS}/{id}"))
        .await
        .map_err(|error: ApiError| error.to_string())?;
    if definition.origin == "dynamic" {
        let stored: StoredDefinition = get(&format!("/api/stored/workflows/{id}"))
            .await
            .map_err(|error: ApiError| error.to_string())?;
        if stored.id != *id {
            return Err("Factory returned a different stored workflow".into());
        }
        definition.input_schema = stored.input_schema;
        definition.step_graph = stored.graph.or(definition.step_graph);
    }
    Ok(definition)
}

#[component]
pub(crate) fn WorkflowDefinition(workflow_id: WorkflowSegment) -> Element {
    rsx! { DefinitionScreen { workflow_id, project: None } }
}

#[component]
pub(crate) fn FactoryWorkflowDefinition(
    project_id: String,
    workflow_id: WorkflowSegment,
) -> Element {
    let child = rsx! {
        DefinitionScreen {
            workflow_id,
            project: Some(project_id.clone()),
        }
    };
    rsx! {
        crate::shell::FactoryShell {
            project_id,
            active: "workflows".to_owned(),
            board_context: false,
            child,
        }
    }
}

#[component]
fn DefinitionScreen(workflow_id: WorkflowSegment, project: Option<String>) -> Element {
    let definition = use_resource({
        let workflow_id = workflow_id.clone();
        move || {
            let workflow_id = workflow_id.clone();
            async move { load_definition(&workflow_id).await }
        }
    });
    rsx! {
        main { class: "workflow-history",
            nav { aria_label: "Workflow navigation",
                Link { to: workflows_route(&project), "All workflows" }
                Link { to: runs_route(&project, workflow_id.clone(), 0), "Workflow runs" }
            }
            match &*definition.read() {
                None => rsx! { p { role: "status", "Loading workflow…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load workflow: {error}") } },
                Some(Ok(definition)) => rsx! {
                    {definition_contents(definition)}
                    if definition.origin == "dynamic" || definition.is_processor_workflow == Some(true) {
                        StartRun { workflow_id, project }
                    }
                },
            }
        }
    }
}

fn definition_contents(definition: &Definition) -> Element {
    let schema = definition.input_schema.as_ref().map(|schema| {
        schema
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .map_or_else(|| format!("{schema:#}"), |parsed| format!("{parsed:#}"))
    });
    rsx! {
        h1 { "{definition.name}" }
        if let Some(description) = &definition.description {
            p { "{description}" }
        }
        section {
            h2 { "Steps" }
            if let Some(steps) = definition.step_graph.as_ref().or(definition.steps.as_ref()).filter(|steps| {
                !steps.is_null() && !steps.as_array().is_some_and(Vec::is_empty) && !steps.as_object().is_some_and(serde_json::Map::is_empty)
            }) {
                CodeView { text: format!("{steps:#}") }
            } else {
                p { "No steps recorded for this workflow." }
            }
        }
        section {
            h2 { "Input schema" }
            if let Some(schema) = schema {
                CodeView { text: schema }
            } else {
                p { "No input schema published for this workflow." }
            }
        }
    }
}

#[component]
fn StartRun(workflow_id: WorkflowSegment, project: Option<String>) -> Element {
    let input = use_signal(|| "{}".to_owned());
    let mut action = use_signal(Action::default);
    let mut prepared = use_signal(|| None::<WorkflowSegment>);
    let navigator = use_navigator();
    let state = action.read();
    rsx! {
        section {
            h2 { "Start a run" }
            if let Some(error) = &state.error {
                ErrorNotice { message: format!("Could not start run: {error}") }
            }
            if state.available() {
                form { class: "factory-details-form",
                    onsubmit: {
                        let workflow_id = workflow_id.clone();
                        let project = project.clone();
                        move |event: FormEvent| {
                            event.prevent_default();
                            let Some((ticket, data)) = action.write().begin_start(&input.peek()) else { return; };
                            prepared.set(None);
                            let workflow_id = workflow_id.clone();
                            let project = project.clone();
                            spawn(async move {
                                let run_id = match actions::prepare(&workflow_id).await {
                                    Ok(run_id) => run_id,
                                    Err(error) => {
                                        action.write().finish::<()>(&ticket, Err(error));
                                        return;
                                    }
                                };
                                prepared.set(Some(run_id.clone()));
                                let result = actions::start(&workflow_id, &run_id, data).await;
                                if action.write().finish(&ticket, result).is_some() {
                                    navigator.push(run_route(&project, workflow_id, run_id));
                                }
                            });
                        }
                    },
                    label { r#for: "workflow-input", "JSON input" }
                    JsonEditor { id: "workflow-input", value: input, rows: 5, disabled: state.pending() }
                    crate::ui::Button { primary: true, submit: true, disabled: state.pending(),
                        if state.pending() { "Starting…" } else { "Start run" }
                    }
                }
            }
            if let Some(run_id) = &*prepared.read() {
                if state.pending() {
                    section { key: "{run_id}",
                        h3 { "Run status" }
                        RunMonitor { workflow_id: workflow_id.clone(), run_id: run_id.clone() }
                    }
                } else {
                    Link { to: run_route(&project, workflow_id.clone(), run_id.clone()), "View prepared run" }
                }
            }
        }
    }
}
