use std::fmt;

use dioxus::prelude::*;

use crate::workflow_runs::ProjectWorkflows;

pub mod client;
pub mod common;
#[path = "run_api.rs"]
pub mod run_api;
#[path = "run_api_model.rs"]
pub mod run_api_model;
#[path = "agent_api.rs"]
pub mod agent_api;
#[path = "agent_api_model.rs"]
pub mod agent_api_model;
pub mod observability;

pub use run_api::{RunApiStart, RunApiWorkflowDetail, RunApiWorkflows};
pub use agent_api::{AgentApiRun, AgentApiWorkflow, AgentApiWorkflowTraces, AgentApiWorkflows};
pub use observability::{ObservabilityFilters, ObservabilityTrace, ObservabilityTraces};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Screen {
    RunApiWorkflows,
    RunApiWorkflowDetail,
    RunApiStart,
    AgentApiWorkflows,
    AgentApiWorkflow,
    AgentApiRun,
    AgentApiWorkflowTraces,
    ObservabilityTraces,
    ObservabilityTrace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum S7Route {
    RunApiWorkflows,
    RunApiWorkflowDetail,
    RunApiStart,
    RunApiStartForWorkflow,
    AgentApiWorkflows,
    AgentApiWorkflowGraph,
    AgentApiRun,
    AgentApiWorkflowTraces,
    ObservabilityTraces,
    ObservabilityTrace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct S7ScreenMetadata {
    pub route: S7Route,
    pub screen: Screen,
    pub path: &'static str,
    pub title: &'static str,
}

impl S7ScreenMetadata {
    pub const fn new(
        route: S7Route,
        screen: Screen,
        path: &'static str,
        title: &'static str,
    ) -> Self {
        Self {
            route,
            screen,
            path,
            title,
        }
    }
}

pub const S7_SCREEN: &[S7ScreenMetadata] = &[
    S7ScreenMetadata::new(
        S7Route::RunApiWorkflows,
        Screen::RunApiWorkflows,
        "/workflows?source=flow",
        "Scarlett workflows",
    ),
    S7ScreenMetadata::new(
        S7Route::RunApiWorkflowDetail,
        Screen::RunApiWorkflowDetail,
        "/workflows/flow/{workflow_id}",
        "Workflow",
    ),
    S7ScreenMetadata::new(
        S7Route::RunApiStart,
        Screen::RunApiStart,
        "/workflows?source=flow",
        "Start a Scarlett workflow",
    ),
    S7ScreenMetadata::new(
        S7Route::RunApiStartForWorkflow,
        Screen::RunApiStart,
        "/workflows?source=flow&workflow_id={workflow_id}",
        "Start a Scarlett workflow",
    ),
    S7ScreenMetadata::new(
        S7Route::AgentApiWorkflows,
        Screen::AgentApiWorkflows,
        "/workflows?source=agent",
        "Agent workflows",
    ),
    S7ScreenMetadata::new(
        S7Route::AgentApiWorkflowGraph,
        Screen::AgentApiWorkflow,
        "/workflows/agent/{workflow_id}?tab=graph",
        "Workflow graph",
    ),
    S7ScreenMetadata::new(
        S7Route::AgentApiRun,
        Screen::AgentApiRun,
        "/workflows/agent/{workflow_id}?tab=graph&run_id={run_id}",
        "Workflow run",
    ),
    S7ScreenMetadata::new(
        S7Route::AgentApiWorkflowTraces,
        Screen::AgentApiWorkflowTraces,
        "/workflows/agent/{workflow_id}?tab=traces",
        "Workflow traces",
    ),
    S7ScreenMetadata::new(
        S7Route::ObservabilityTraces,
        Screen::ObservabilityTraces,
        "/observability/traces",
        "Traces",
    ),
    S7ScreenMetadata::new(
        S7Route::ObservabilityTrace,
        Screen::ObservabilityTrace,
        "/observability/traces/{trace_id}",
        "Trace",
    ),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct S7;

pub fn registration() -> S7 {
    S7
}

impl S7 {
    pub fn screens(&self) -> &'static [S7ScreenMetadata] {
        S7_SCREEN
    }

    pub fn render(
        &self,
        screen: Screen,
        workflow_id: Option<String>,
        run_id: Option<String>,
        trace_id: Option<String>,
    ) -> Element {
        rsx! { ProjectWorkflows { children: rsx! { ScreenContent { screen, workflow_id, run_id, trace_id } } } }
    }
}

#[component]
fn ScreenContent(
    screen: Screen,
    workflow_id: Option<String>,
    run_id: Option<String>,
    trace_id: Option<String>,
) -> Element {
    match screen {
        Screen::RunApiWorkflows => rsx! { RunApiWorkflows {} },
        Screen::RunApiWorkflowDetail => match workflow_id {
            Some(workflow_id) => rsx! {
                for (key, workflow_id) in [(workflow_id.clone(), workflow_id)] {
                    RunApiWorkflowDetail { key: "{key}", workflow_id }
                }
            },
            None => rsx! { p { role: "alert", "A workflow ID is required." } },
        },
        Screen::RunApiStart => rsx! { RunApiStart { workflow_id } },
        Screen::AgentApiWorkflows => rsx! { AgentApiWorkflows {} },
        Screen::AgentApiWorkflow | Screen::AgentApiRun | Screen::AgentApiWorkflowTraces => {
            match workflow_id {
                Some(workflow_id) => {
                    let key = format!("{workflow_id}/{run_id:?}/{screen:?}");
                    let active_tab = Some(
                        if screen == Screen::AgentApiWorkflowTraces {
                            "traces"
                        } else {
                            "graph"
                        }
                        .to_owned(),
                    );
                    rsx! {
                        for (key, workflow_id, run_id, active_tab) in [(key, workflow_id, run_id, active_tab)] {
                            AgentApiWorkflow { key: "{key}", workflow_id, run_id, active_tab }
                        }
                    }
                }
                None => rsx! { p { role: "alert", "A workflow ID is required." } },
            }
        }
        Screen::ObservabilityTraces => {
            rsx! { ObservabilityTraces { filters: ObservabilityFilters::default() } }
        }
        Screen::ObservabilityTrace => match trace_id {
            Some(trace_id) => {
                rsx! { ObservabilityTrace { trace_id, filters: ObservabilityFilters::default() } }
            }
            None => rsx! { p { role: "alert", "A trace ID is required." } },
        },
    }
}

impl fmt::Display for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RunApiWorkflows => "run-api-workflows",
            Self::RunApiWorkflowDetail => "run-api-workflow-detail",
            Self::RunApiStart => "run-api-start",
            Self::AgentApiWorkflows => "agent-api-workflows",
            Self::AgentApiWorkflow => "agent-api-workflow",
            Self::AgentApiRun => "agent-api-run",
            Self::AgentApiWorkflowTraces => "agent-api-workflow-traces",
            Self::ObservabilityTraces => "observability-traces",
            Self::ObservabilityTrace => "observability-trace",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_exposes_the_exact_route_and_screen_table() {
        let registration = registration();
        assert_eq!(registration.screens(), S7_SCREEN);
        let expected = [
            (
                S7Route::RunApiWorkflows,
                Screen::RunApiWorkflows,
                "/workflows?source=flow",
                "Scarlett workflows",
            ),
            (
                S7Route::RunApiWorkflowDetail,
                Screen::RunApiWorkflowDetail,
                "/workflows/flow/{workflow_id}",
                "Workflow",
            ),
            (
                S7Route::RunApiStart,
                Screen::RunApiStart,
                "/workflows?source=flow",
                "Start a Scarlett workflow",
            ),
            (
                S7Route::RunApiStartForWorkflow,
                Screen::RunApiStart,
                "/workflows?source=flow&workflow_id={workflow_id}",
                "Start a Scarlett workflow",
            ),
            (
                S7Route::AgentApiWorkflows,
                Screen::AgentApiWorkflows,
                "/workflows?source=agent",
                "Agent workflows",
            ),
            (
                S7Route::AgentApiWorkflowGraph,
                Screen::AgentApiWorkflow,
                "/workflows/agent/{workflow_id}?tab=graph",
                "Workflow graph",
            ),
            (
                S7Route::AgentApiRun,
                Screen::AgentApiRun,
                "/workflows/agent/{workflow_id}?tab=graph&run_id={run_id}",
                "Workflow run",
            ),
            (
                S7Route::AgentApiWorkflowTraces,
                Screen::AgentApiWorkflowTraces,
                "/workflows/agent/{workflow_id}?tab=traces",
                "Workflow traces",
            ),
            (
                S7Route::ObservabilityTraces,
                Screen::ObservabilityTraces,
                "/observability/traces",
                "Traces",
            ),
            (
                S7Route::ObservabilityTrace,
                Screen::ObservabilityTrace,
                "/observability/traces/{trace_id}",
                "Trace",
            ),
        ];
        let actual = S7_SCREEN
            .iter()
            .map(|entry| (entry.route, entry.screen, entry.path, entry.title))
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}
