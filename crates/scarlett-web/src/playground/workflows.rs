use dioxus::prelude::*;

use super::ProjectPage;
use crate::{routes::Route, shell::Redirect, workflow_runs::{WorkflowSegment, workflow_project}};

#[component]
pub(crate) fn WorkflowGraph(id: WorkflowSegment, project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Workflow graph", active: "workflows", WorkflowPanel { id, run: None, tab: None } } }
}

#[component]
pub(crate) fn WorkflowGraphRun(id: WorkflowSegment, run_id: WorkflowSegment, project: Option<String>) -> Element {
    rsx! { ProjectPage { project, title: "Workflow run", active: "workflows", WorkflowPanel { id, run: Some(run_id), tab: None } } }
}

#[component]
pub(crate) fn WorkflowTraces(id: WorkflowSegment, project: Option<String>, run_id: Option<WorkflowSegment>) -> Element {
    rsx! { ProjectPage { project, title: "Workflow traces", active: "workflows", WorkflowPanel { id, run: run_id, tab: Some("traces".to_owned()) } } }
}

#[component]
fn WorkflowPanel(id: WorkflowSegment, run: Option<WorkflowSegment>, tab: Option<String>) -> Element {
    rsx! { Redirect { to: Route::FactoryAgentApiWorkflowDefinition {
        project_id: workflow_project().0, id, tab, run_id: run,
    } } }
}
