use dioxus::prelude::*;

use super::ProjectPage;
use crate::{routes::Route, screens::workflows::AgentApiWorkflow, workflow_runs::{WorkflowSegment, workflow_project}};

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
    let project = Some(workflow_project().0);
    let workflow_id = id.as_str().to_owned();
    let run_id = run.as_ref().map(|run| run.as_str().to_owned());
    let key = format!("{id}/{run_id:?}/{tab:?}");
    rsx! {
        nav { aria_label: "Workflow views",
            Link { to: Route::WorkflowGraph { id: id.clone(), project: project.clone() }, "Graph" }
            if let Some(run_id) = run.clone() { Link { to: Route::WorkflowGraphRun { id: id.clone(), run_id, project: project.clone() }, "Current run" } }
            Link { to: Route::WorkflowTraces { id, project, run_id: run }, "Traces" }
        }
        AgentApiWorkflow { key: "{key}", workflow_id, run_id, active_tab: tab }
    }
}
