use std::fmt;

use dioxus::prelude::*;

use crate::workflow_runs::ProjectWorkflows;

pub mod client;
pub mod common;
pub mod fabro;
pub mod fabro_model;
pub mod mastra;
pub mod mastra_model;
pub mod observability;

pub use fabro::{FabroStart, FabroWorkflowDetail, FabroWorkflows};
pub use mastra::{MastraRun, MastraWorkflow, MastraWorkflowTraces, MastraWorkflows};
pub use observability::{ObservabilityFilters, ObservabilityTrace, ObservabilityTraces};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Screen {
    FabroWorkflows,
    FabroWorkflowDetail,
    FabroStart,
    MastraWorkflows,
    MastraWorkflow,
    MastraRun,
    MastraWorkflowTraces,
    ObservabilityTraces,
    ObservabilityTrace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum S7Route {
    FabroWorkflows,
    FabroWorkflowDetail,
    FabroStart,
    FabroStartForWorkflow,
    MastraWorkflows,
    MastraWorkflowGraph,
    MastraRun,
    MastraWorkflowTraces,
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
        S7Route::FabroWorkflows,
        Screen::FabroWorkflows,
        "/workflows?source=fabro",
        "Fabro workflows",
    ),
    S7ScreenMetadata::new(
        S7Route::FabroWorkflowDetail,
        Screen::FabroWorkflowDetail,
        "/workflows/fabro/{workflow_id}",
        "Workflow",
    ),
    S7ScreenMetadata::new(
        S7Route::FabroStart,
        Screen::FabroStart,
        "/workflows?source=fabro",
        "Start a Fabro workflow",
    ),
    S7ScreenMetadata::new(
        S7Route::FabroStartForWorkflow,
        Screen::FabroStart,
        "/workflows?source=fabro&workflow_id={workflow_id}",
        "Start a Fabro workflow",
    ),
    S7ScreenMetadata::new(
        S7Route::MastraWorkflows,
        Screen::MastraWorkflows,
        "/workflows?source=mastra",
        "Mastra workflows",
    ),
    S7ScreenMetadata::new(
        S7Route::MastraWorkflowGraph,
        Screen::MastraWorkflow,
        "/workflows/mastra/{workflow_id}?tab=graph",
        "Workflow graph",
    ),
    S7ScreenMetadata::new(
        S7Route::MastraRun,
        Screen::MastraRun,
        "/workflows/mastra/{workflow_id}?tab=graph&run_id={run_id}",
        "Workflow run",
    ),
    S7ScreenMetadata::new(
        S7Route::MastraWorkflowTraces,
        Screen::MastraWorkflowTraces,
        "/workflows/mastra/{workflow_id}?tab=traces",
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
        Screen::FabroWorkflows => rsx! { FabroWorkflows {} },
        Screen::FabroWorkflowDetail => match workflow_id {
            Some(workflow_id) => rsx! {
                for (key, workflow_id) in [(workflow_id.clone(), workflow_id)] {
                    FabroWorkflowDetail { key: "{key}", workflow_id }
                }
            },
            None => rsx! { p { role: "alert", "A workflow ID is required." } },
        },
        Screen::FabroStart => rsx! { FabroStart { workflow_id } },
        Screen::MastraWorkflows => rsx! { MastraWorkflows {} },
        Screen::MastraWorkflow | Screen::MastraRun | Screen::MastraWorkflowTraces => {
            match workflow_id {
                Some(workflow_id) => {
                    let key = format!("{workflow_id}/{run_id:?}/{screen:?}");
                    let active_tab = Some(
                        if screen == Screen::MastraWorkflowTraces {
                            "traces"
                        } else {
                            "graph"
                        }
                        .to_owned(),
                    );
                    rsx! {
                        for (key, workflow_id, run_id, active_tab) in [(key, workflow_id, run_id, active_tab)] {
                            MastraWorkflow { key: "{key}", workflow_id, run_id, active_tab }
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
            Self::FabroWorkflows => "fabro-workflows",
            Self::FabroWorkflowDetail => "fabro-workflow-detail",
            Self::FabroStart => "fabro-start",
            Self::MastraWorkflows => "mastra-workflows",
            Self::MastraWorkflow => "mastra-workflow",
            Self::MastraRun => "mastra-run",
            Self::MastraWorkflowTraces => "mastra-workflow-traces",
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
                S7Route::FabroWorkflows,
                Screen::FabroWorkflows,
                "/workflows?source=fabro",
                "Fabro workflows",
            ),
            (
                S7Route::FabroWorkflowDetail,
                Screen::FabroWorkflowDetail,
                "/workflows/fabro/{workflow_id}",
                "Workflow",
            ),
            (
                S7Route::FabroStart,
                Screen::FabroStart,
                "/workflows?source=fabro",
                "Start a Fabro workflow",
            ),
            (
                S7Route::FabroStartForWorkflow,
                Screen::FabroStart,
                "/workflows?source=fabro&workflow_id={workflow_id}",
                "Start a Fabro workflow",
            ),
            (
                S7Route::MastraWorkflows,
                Screen::MastraWorkflows,
                "/workflows?source=mastra",
                "Mastra workflows",
            ),
            (
                S7Route::MastraWorkflowGraph,
                Screen::MastraWorkflow,
                "/workflows/mastra/{workflow_id}?tab=graph",
                "Workflow graph",
            ),
            (
                S7Route::MastraRun,
                Screen::MastraRun,
                "/workflows/mastra/{workflow_id}?tab=graph&run_id={run_id}",
                "Workflow run",
            ),
            (
                S7Route::MastraWorkflowTraces,
                Screen::MastraWorkflowTraces,
                "/workflows/mastra/{workflow_id}?tab=traces",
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
