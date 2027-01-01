use std::fmt;

use dioxus::prelude::*;

pub mod client;
pub mod common;
pub mod fabro;
pub mod fabro_model;
pub mod mastra;
pub mod mastra_model;
pub mod observability;

pub use fabro::{FabroStart, FabroWorkflowDetail, FabroWorkflows};
pub use mastra::{MastraRun, MastraWorkflow, MastraWorkflowTraces, MastraWorkflows};
pub use observability::{ObservabilityTrace, ObservabilityTraces};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteMetadata {
    pub screen: Screen,
    pub path: &'static str,
    pub title: &'static str,
}

impl RouteMetadata {
    pub const fn new(screen: Screen, path: &'static str, title: &'static str) -> Self {
        Self { screen, path, title }
    }
}

pub const ROUTES: &[RouteMetadata] = &[
    RouteMetadata::new(Screen::FabroWorkflows, "/workflows", "Workflows"),
    RouteMetadata::new(Screen::FabroWorkflowDetail, "/workflows/{workflow_id}", "Workflow"),
    RouteMetadata::new(Screen::FabroStart, "/start", "Start a workflow"),
    RouteMetadata::new(Screen::FabroStart, "/start/{workflow_id}", "Start a workflow"),
    RouteMetadata::new(Screen::MastraWorkflows, "/workflows", "Workflows"),
    RouteMetadata::new(Screen::MastraWorkflow, "/workflows/{workflow_id}/graph", "Workflow graph"),
    RouteMetadata::new(Screen::MastraRun, "/workflows/{workflow_id}/graph/{run_id}", "Workflow run"),
    RouteMetadata::new(Screen::MastraWorkflowTraces, "/workflows/{workflow_id}/traces", "Workflow traces"),
    RouteMetadata::new(Screen::ObservabilityTraces, "/observability/traces", "Traces"),
    RouteMetadata::new(Screen::ObservabilityTrace, "/observability/traces/{trace_id}", "Trace"),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct S7;

pub fn registration() -> S7 {
    S7
}

impl S7 {
    pub fn routes(&self) -> &'static [RouteMetadata] {
        ROUTES
    }

    pub fn render(&self, screen: Screen, workflow_id: Option<String>, run_id: Option<String>, trace_id: Option<String>) -> Element {
        match screen {
            Screen::FabroWorkflows => rsx! { FabroWorkflows {} },
            Screen::FabroWorkflowDetail => rsx! { FabroWorkflowDetail { workflow_id: workflow_id.unwrap_or_default() } },
            Screen::FabroStart => rsx! { FabroStart { workflow_id } },
            Screen::MastraWorkflows => rsx! { MastraWorkflows {} },
            Screen::MastraWorkflow => rsx! { MastraWorkflow { workflow_id: workflow_id.unwrap_or_default(), run_id: None, active_tab: Some("graph".to_owned()) } },
            Screen::MastraRun => rsx! { MastraWorkflow { workflow_id: workflow_id.unwrap_or_default(), run_id, active_tab: Some("graph".to_owned()) } },
            Screen::MastraWorkflowTraces => rsx! { MastraWorkflowTraces { workflow_id: workflow_id.unwrap_or_default() } },
            Screen::ObservabilityTraces => rsx! { ObservabilityTraces {} },
            Screen::ObservabilityTrace => rsx! { ObservabilityTrace { trace_id: trace_id.unwrap_or_default() } },
        }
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
    fn registration_exposes_every_screen_and_route() {
        let registration = registration();
        assert_eq!(registration.routes(), ROUTES);
        for route in ROUTES {
            assert!(!route.path.is_empty());
            assert!(!route.title.is_empty());
            assert!(!route.screen.to_string().is_empty());
        }
        let screens = ROUTES.iter().map(|route| route.screen).collect::<std::collections::BTreeSet<_>>();
        assert!(screens.contains(&Screen::FabroWorkflows));
        assert!(screens.contains(&Screen::FabroWorkflowDetail));
        assert!(screens.contains(&Screen::FabroStart));
        assert!(screens.contains(&Screen::MastraWorkflows));
        assert!(screens.contains(&Screen::MastraWorkflow));
        assert!(screens.contains(&Screen::MastraRun));
        assert!(screens.contains(&Screen::MastraWorkflowTraces));
    }
}
