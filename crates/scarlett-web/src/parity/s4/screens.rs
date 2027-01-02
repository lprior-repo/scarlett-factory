use dioxus::prelude::*;

use super::common::{Loading, RunLoadError, runs_path};
use super::detail::{RunDetailScreen, RunTab};
use super::list::{ListMode, RunsListScreen};
use super::{ScreenContext, ScreenKind};

pub fn runs_list(context: ScreenContext) -> Element {
    rsx! { RunsListScreen { project: context.project_id, api: context.api, mode: ListMode::Project, parent_id: None, context: context.query } }
}

pub fn preview_runs_list(context: ScreenContext) -> Element {
    rsx! { RunsListScreen { project: context.project_id, api: context.api, mode: ListMode::Preview, parent_id: None, context: context.query } }
}

pub fn run_overview(context: ScreenContext) -> Element {
    detail(context, RunTab::Overview)
}

pub fn run_stages(context: ScreenContext) -> Element {
    detail(context, RunTab::Stages)
}

pub fn run_children(context: ScreenContext) -> Element {
    detail(context, RunTab::Children)
}

pub fn run_usage(context: ScreenContext) -> Element {
    detail(context, RunTab::Usage)
}

pub fn preview_run(context: ScreenContext) -> Element {
    let tab = match context.tab.as_deref() {
        Some("graph") => RunTab::PreviewGraph,
        Some("changes") => RunTab::PreviewChanges,
        Some("timeline") => RunTab::PreviewTimeline,
        _ => RunTab::PreviewSteps,
    };
    detail(context, tab)
}

#[component]
fn PairScreen(project: String, run_id: String, api: super::client::Api) -> Element {
    let mut revision = use_signal(|| 0u64);
    let request_project = project.clone();
    let request_run_id = run_id.clone();
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(
        api,
        request_project,
        request_run_id,
        refresh,
    )| {
        let _ = refresh;
        async move { api.run(&request_project, &request_run_id).await }
    }));
    rsx! {
        main { class: "s4-pair",
            a { href: "{runs_path(&project)}", "All runs" }
            match &*resource.read() {
                None => rsx! { Loading { label: "Loading run…" } },
                Some(Err(error)) => rsx! {
                    RunLoadError { project: project.clone(), error: error.clone(), run_id: run_id.clone(), on_retry: move |_| revision += 1 }
                },
                Some(Ok(_)) => rsx! { section { tabindex: -1, aria_label: "Pair", h1 { "Pair" } p { "Not available yet" } p { "Pair is on the map but not built yet." } } },
            }
        }
    }
}

pub fn run_pair(context: ScreenContext) -> Element {
    rsx! { PairScreen { project: context.project_id, run_id: context.run_id.unwrap_or_default(), api: context.api } }
}

fn detail(context: ScreenContext, tab: RunTab) -> Element {
    let ScreenContext {
        project_id,
        run_id,
        stage_id,
        api,
        ..
    } = context;
    match run_id {
        Some(run_id) => {
            rsx! { RunDetailScreen { project: project_id, api, run_id, tab, stage_id } }
        }
        None => {
            let back = runs_path(&project_id);
            rsx! {
                main { class: "s4-error", role: "alert",
                    h2 { "Run not found" }
                    p { "A run id is required for this screen." }
                    a { href: back, "All runs" }
                }
            }
        }
    }
}

pub fn kind_for_path(path: &str) -> Option<ScreenKind> {
    super::registration()
        .screens
        .into_iter()
        .find(|screen| screen.path == path)
        .map(|screen| screen.kind)
}
