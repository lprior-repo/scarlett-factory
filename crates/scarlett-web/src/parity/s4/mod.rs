pub mod client;
pub mod common;
pub mod detail;
pub mod graph;
pub mod list;
pub mod logs;
pub mod model;
pub mod questions;
pub mod screens;
pub mod usage;

use std::collections::BTreeMap;

use dioxus::prelude::*;

pub const RUN_API_MOUNTED: bool = client::RUN_API_MOUNTED;

pub fn unavailable(project_id: &str) -> Element {
    rsx! {
        main { class: "s4-error", role: "alert",
            h1 { "Run API unavailable" }
            p { "This Scarlett server does not mount the run API required by these screens. No run data was requested." }
            p { "Project: {project_id}" }
            a { href: format!("/factories/{}", client::encode(project_id)), "Back to factory" }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenKind {
    RunsList,
    PreviewRunsList,
    RunOverview,
    RunStages,
    RunChildren,
    RunUsage,
    PreviewRun,
    RunPair,
}

#[derive(Clone, Default)]
pub struct ScreenContext {
    pub project_id: String,
    pub run_id: Option<String>,
    pub tab: Option<String>,
    pub stage_id: Option<String>,
    pub query: BTreeMap<String, Vec<String>>,
    pub api: client::Api,
    pub graph: Option<scarlett_flow::graph::Graph>,
}

impl std::fmt::Debug for ScreenContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScreenContext")
            .field("project_id", &self.project_id)
            .field("run_id", &self.run_id)
            .field("tab", &self.tab)
            .field("stage_id", &self.stage_id)
            .field("query", &self.query)
            .field("graph", &self.graph)
            .finish_non_exhaustive()
    }
}

impl PartialEq for ScreenContext {
    fn eq(&self, other: &Self) -> bool {
        self.project_id == other.project_id
            && self.run_id == other.run_id
            && self.tab == other.tab
            && self.stage_id == other.stage_id
            && self.query == other.query
            && self.graph == other.graph
    }
}

impl ScreenContext {
    pub fn with_api(mut self, api: client::Api) -> Self {
        self.api = api;
        self
    }

    pub fn first(&self, key: &str) -> Option<&str> {
        self.query
            .get(key)
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    pub fn flag(&self, key: &str) -> bool {
        self.query.contains_key(key)
    }

    pub fn run(&self) -> Result<&str, &'static str> {
        self.run_id
            .as_deref()
            .ok_or("A run id is required for this screen.")
    }
}

#[derive(Clone, Copy)]
pub struct ScreenDescriptor {
    pub kind: ScreenKind,
    pub path: &'static str,
    pub child_path: Option<&'static str>,
    pub render: fn(ScreenContext) -> Element,
}

pub struct Registration {
    pub screens: [ScreenDescriptor; 8],
}

pub fn registration() -> Registration {
    Registration {
        screens: [
            ScreenDescriptor {
                kind: ScreenKind::RunsList,
                path: "/factories/:project_id/runs",
                child_path: None,
                render: screens::runs_list,
            },
            ScreenDescriptor {
                kind: ScreenKind::RunOverview,
                path: "/factories/:project_id/runs/:run_id",
                child_path: None,
                render: screens::run_overview,
            },
            ScreenDescriptor {
                kind: ScreenKind::RunStages,
                path: "/factories/:project_id/runs/:run_id/stages",
                child_path: Some("/factories/:project_id/runs/:run_id/stages/:stage_id"),
                render: screens::run_stages,
            },
            ScreenDescriptor {
                kind: ScreenKind::RunChildren,
                path: "/factories/:project_id/runs/:run_id/children",
                child_path: None,
                render: screens::run_children,
            },
            ScreenDescriptor {
                kind: ScreenKind::RunUsage,
                path: "/factories/:project_id/runs/:run_id/usage",
                child_path: None,
                render: screens::run_usage,
            },
            ScreenDescriptor {
                kind: ScreenKind::PreviewRunsList,
                path: "/factories/:project_id/preview/runs",
                child_path: None,
                render: screens::preview_runs_list,
            },
            ScreenDescriptor {
                kind: ScreenKind::PreviewRun,
                path: "/factories/:project_id/preview/runs/:run_id/:tab",
                child_path: Some("/factories/:project_id/preview/runs/:run_id/steps/:step_id"),
                render: screens::preview_run,
            },
            ScreenDescriptor {
                kind: ScreenKind::RunPair,
                path: "/factories/:project_id/preview/runs/:run_id/pair",
                child_path: None,
                render: screens::run_pair,
            },
        ],
    }
}

pub fn render(kind: ScreenKind, context: ScreenContext) -> Element {
    if !RUN_API_MOUNTED {
        return unavailable(&context.project_id);
    }
    registration()
        .screens
        .into_iter()
        .find(|screen| screen.kind == kind)
        .map_or_else(|| rsx! {}, |screen| (screen.render)(context))
}

pub fn registration_paths() -> Vec<(&'static str, Option<&'static str>)> {
    registration()
        .screens
        .into_iter()
        .map(|screen| (screen.path, screen.child_path))
        .collect()
}
