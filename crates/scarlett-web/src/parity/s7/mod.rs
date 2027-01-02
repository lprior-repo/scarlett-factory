use dioxus::prelude::*;

pub mod client;
pub mod common;
pub mod mastra;
pub mod mastra_model;
pub mod observability;

pub use mastra::{MastraWorkflow, MastraWorkflowTraces, MastraWorkflows};
pub use observability::{ObservabilityTrace, ObservabilityTraces};

/// Screens mounted by the real router in `main.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    MastraWorkflow,
    MastraRun,
    MastraWorkflowTraces,
    ObservabilityTrace,
}

impl Screen {
    pub fn render(
        self,
        workflow_id: Option<String>,
        run_id: Option<String>,
        trace_id: Option<String>,
    ) -> Element {
        match self {
            Screen::MastraWorkflow => rsx! {
                MastraWorkflow {
                    workflow_id: workflow_id.unwrap_or_default(),
                    run_id: None,
                    active_tab: Some("graph".to_owned()),
                }
            },
            Screen::MastraRun => rsx! {
                MastraWorkflow {
                    workflow_id: workflow_id.unwrap_or_default(),
                    run_id,
                    active_tab: Some("graph".to_owned()),
                }
            },
            Screen::MastraWorkflowTraces => rsx! {
                MastraWorkflowTraces { workflow_id: workflow_id.unwrap_or_default() }
            },
            Screen::ObservabilityTrace => rsx! {
                ObservabilityTrace { trace_id: trace_id.unwrap_or_default() }
            },
        }
    }
}
