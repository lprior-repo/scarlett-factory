use dioxus::prelude::*;

use super::client::{Api, ApiError, navigate_local};
use super::common::{
    Empty, Failure, Loading, Notice, RunLoadError, RunShell, Steering, TitleEditor, action_message,
    run_path, runs_path,
};
use super::graph::{Direction, zoom};
use super::list::{ListMode, RunsListScreen};
use super::logs::CommandLogs;
use super::model::{ActionResult, EventPage, Page, Run, Stage, selected_stage, timeline_entry};
use super::questions::Questions;
use super::usage::UsageView;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const RUN_POLL_INTERVAL_MS: u32 = 5_000;

#[component]
pub fn RunDetailScreen(
    project: String,
    api: Api,
    run_id: String,
    tab: RunTab,
    stage_id: Option<String>,
) -> Element {
    let mut revision = use_signal(|| 0u64);
    let request_api = api.clone();
    let request_project = project.clone();
    let request_run_id = run_id.clone();
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(
        request_api,
        request_project,
        request_run_id,
        refresh,
    )| {
        let _ = refresh;
        async move { request_api.run(&request_project, &request_run_id).await }
    }));
    use_effect(move || {
        if resource.state()() != UseResourceState::Ready {
            return;
        }
        if !resource.read().as_ref().is_some_and(|result| {
            result.as_ref().is_ok_and(|run| !run.terminal() || run.needs_approval())
        }) {
            return;
        }
        let current = *revision.peek();
        spawn(async move {
            gloo_timers::future::TimeoutFuture::new(RUN_POLL_INTERVAL_MS).await;
            if *revision.peek() == current {
                revision.set(current.wrapping_add(1));
            }
        });
    });
    let mut notice = use_signal(|| None::<ActionResult>);
    let mut confirm_action = use_signal(|| None::<String>);
    let loaded = resource.read();
    match &*loaded {
        None => rsx! { Loading { label: "Loading run…" } },
        Some(Err(error)) => {
            rsx! { RunLoadError { project: project.clone(), error: error.clone(), run_id: run_id.clone(), on_retry: move |_| revision += 1 } }
        }
        Some(Ok(run)) => {
            let run = run.clone();
            let id = run.id.clone();
            let action_run_id = id.clone();
            let project_id = project.clone();
            let api_for_actions = api.clone();
            let confirmation_action = confirm_action();
            let confirmation = confirmation_action.as_deref().map(|confirmed| {
                let (title, description, confirm_label) = match confirmed {
                    "delete" => (
                        "Delete this run?".to_owned(),
                        format!("This permanently removes {} and its durable state. This action cannot be undone.", run.title),
                        "Delete run",
                    ),
                    "cancel" => (
                        "Cancel this run?".to_owned(),
                        "This requests cancellation of the running agent. This cannot be undone.".to_owned(),
                        "Cancel run",
                    ),
                    _ => (
                        "Deny this run?".to_owned(),
                        "This denies the pending approval request. This cannot be undone.".to_owned(),
                        "Deny run",
                    ),
                };
                (confirmed.to_owned(), title, description, confirm_label)
            });
            rsx! {
                RunShell {
                    project: project.clone(),
                    run: run.clone(),
                    notice: notice(),
                    active: tab.path_suffix().to_owned(),
                    on_action: move |action: String| {
                        if let Some(confirmed) = confirmation_for(&action) {
                            confirm_action.set(Some(confirmed.to_owned()));
                            return;
                        }
                        confirm_action.set(None);
                        notice.set(Some(ActionResult::pending(&action)));
                        spawn(run_action(
                            api_for_actions.clone(),
                            project_id.clone(),
                            action_run_id.clone(),
                            action,
                            notice,
                            revision,
                        ));
                    },
                    TitleEditor { project: project.clone(), api: api.clone(), run: run.clone(), on_saved: move |_| revision += 1 }
                    if matches!(tab, RunTab::Overview | RunTab::PreviewGraph) {
                        if let Some(question) = run.current_question.clone() {
                            super::questions::QuestionForm {
                                key: "{question.id}", project: project.clone(), api: api.clone(), run_id: id.clone(), question,
                                on_answered: move |result| { notice.set(Some(result)); revision += 1; }
                            }
                        }
                        if run.terminal() {
                            super::pull_request::RunPullRequest { key: "{project}/{id}", project: project.clone(), api: api.clone(), run_id: id.clone() }
                        }
                    }
                    RunTabContent { project: project.clone(), api: api.clone(), run: run.clone(), tab, stage_id: stage_id.clone() }
                    if run.status() == "running" || run.current_question.is_some() {
                        Steering { project: project.clone(), api: api.clone(), run_id: run.id.clone(), enabled: run.status() == "running", on_sent: move |result| notice.set(Some(result)) }
                    }
                }
                if let Some((confirmed, title, description, confirm_label)) = confirmation {
                    crate::ui::Dialog {
                        title,
                        on_close: move |_| confirm_action.set(None),
                        p { "{description}" }
                        div { class: "runs-dialog-actions",
                            button { r#type: "button", onclick: move |_| confirm_action.set(None), if confirmed == "delete" { "Keep run" } else { "Back" } }
                            button { r#type: "button", onclick: {
                                let id = id.clone();
                                let api = api.clone();
                                let project = project.clone();
                                move |_| {
                                    confirm_action.set(None);
                                    notice.set(Some(ActionResult::pending(&confirmed)));
                                    spawn(run_action(
                                        api.clone(),
                                        project.clone(),
                                        id.clone(),
                                        confirmed.clone(),
                                        notice,
                                        revision,
                                    ));
                                }
                            }, {confirm_label} }
                        }
                    }
                }
            }
        }
    }
}

fn confirmation_for(action: &str) -> Option<&str> {
    action
        .strip_suffix("-confirm")
        .filter(|confirmed| matches!(*confirmed, "delete" | "cancel" | "deny"))
}

async fn run_action(
    api: Api,
    project: String,
    id: String,
    action: String,
    mut notice: Signal<Option<ActionResult>>,
    mut revision: Signal<u64>,
) {
    let outcome = if action == "delete" {
        api.delete(&project, &id)
            .await
            .map(|()| ActionOutcome::Deleted)
    } else {
        perform_action(&api, &project, &id, &action).await
    };
    match outcome {
        Ok(ActionOutcome::Refresh(message)) => {
            notice.set(Some(ActionResult::success(&action, message)))
        }
        Ok(ActionOutcome::Navigate(path, message)) => {
            if navigate_local(&path) {
                notice.set(Some(ActionResult::success(&action, message)));
            } else {
                notice.set(Some(ActionResult::failure(
                    &action,
                    "The action succeeded, but this browser could not open the returned local page. Refresh to see the result.",
                )));
            }
        }
        Ok(ActionOutcome::Deleted) => {
            let path = runs_path(&project);
            if !navigate_local(&path) {
                notice.set(Some(ActionResult::failure(
                    "delete",
                    "Run deleted. Open the runs list to continue.",
                )));
            }
        }
        Err(error) => notice.set(Some(ActionResult::failure(
            &action,
            action_message(&error, &action),
        ))),
    }
    revision += 1;
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RunTab {
    #[default]
    Overview,
    Stages,
    Children,
    Usage,
    PreviewSteps,
    PreviewGraph,
    PreviewChanges,
    PreviewTimeline,
}

impl RunTab {
    fn path_suffix(self) -> &'static str {
        match self {
            Self::Overview | Self::PreviewGraph => "",
            Self::Stages | Self::PreviewSteps => "stages",
            Self::Children => "children",
            Self::Usage => "usage",
            Self::PreviewChanges => "files",
            Self::PreviewTimeline => "timeline",
        }
    }
}

#[component]
fn RunTabContent(
    project: String,
    api: Api,
    run: Run,
    tab: RunTab,
    stage_id: Option<String>,
) -> Element {
    match tab {
        RunTab::Overview | RunTab::PreviewGraph => {
            rsx! { GraphScreen { project, api, run_id: run.id } }
        }
        RunTab::Stages | RunTab::PreviewSteps => {
            rsx! { StagesScreen { project, api, run_id: run.id, stage_id, preview: tab == RunTab::PreviewSteps } }
        }
        RunTab::Children => {
            rsx! { RunsListScreen { project, api, mode: ListMode::Children, parent_id: Some(run.id) } }
        }
        RunTab::Usage => rsx! { UsageScreen { project, api, run_id: run.id } },
        RunTab::PreviewChanges => rsx! { ChangesScreen { project, api, run_id: run.id } },
        RunTab::PreviewTimeline => {
            rsx! { TimelineScreen { project, api, run_id: run.id.clone(), run } }
        }
    }
}

#[component]
pub fn GraphScreen(project: String, api: Api, run_id: String) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut direction = use_signal(|| Direction::LeftRight);
    let request_api = api.clone();
    let request_project = project.clone();
    let request_run_id = run_id.clone();
    let refresh = revision();
    let selected_direction = direction();
    let resource = use_resource(use_reactive!(|(
        request_api,
        request_project,
        request_run_id,
        refresh,
        selected_direction,
    )| {
        let _ = refresh;
        async move {
            let stages = request_api
                .stages(&request_project, &request_run_id)
                .await?;
            let svg = request_api
                .graph_svg(
                    &request_project,
                    &request_run_id,
                    selected_direction.as_str(),
                )
                .await?;
            Ok::<_, ApiError>((stages, svg))
        }
    }));
    let mut scale = use_signal(|| 100u16);
    let loaded = resource.read();
    rsx! {
        section { class: "runs-graph-screen", aria_label: "Workflow graph",
            div { class: "runs-graph-toolbar", role: "toolbar", aria_label: "Graph controls", onkeydown: move |event| {
                match event.key().to_string().as_str() {
                    "+" | "=" => scale.set(zoom(scale(), 1, direction())),
                    "-" => scale.set(zoom(scale(), -1, direction())),
                    "0" => scale.set(100),
                    "ArrowRight" | "ArrowDown" => direction.set(Direction::LeftRight),
                    "ArrowLeft" | "ArrowUp" => direction.set(Direction::TopBottom),
                    _ => return,
                }
                event.prevent_default();
            },
                button { r#type: "button", title: "Left to right", aria_pressed: direction() == Direction::LeftRight, onclick: move |_| { direction.set(Direction::LeftRight); scale.set(100); }, "Left to right" }
                button { r#type: "button", title: "Top to bottom", aria_pressed: direction() == Direction::TopBottom, onclick: move |_| { direction.set(Direction::TopBottom); scale.set(100); }, "Top to bottom" }
                button { r#type: "button", aria_label: "Fit graph to window", onclick: move |_| scale.set(100), "Fit to window" }
                button { r#type: "button", aria_label: "Zoom out", disabled: scale() <= 25, onclick: move |_| scale.set(zoom(scale(), -1, direction())), "Zoom out" }
                button { r#type: "button", aria_label: "Zoom in", disabled: scale() >= if direction() == Direction::LeftRight { 400u16 } else { 200u16 }, onclick: move |_| scale.set(zoom(scale(), 1, direction())), "Zoom in" }
                output { aria_live: "polite", "{scale()}%" }
            }
            match &*loaded {
                None => rsx! { Loading { label: "Loading workflow graph…" } },
                Some(Err(error)) => rsx! { Failure { title: "Couldn't render workflow graph", message: error.to_string(), on_retry: move |_| revision += 1 } },
                Some(Ok((page, svg))) => rsx! {
                    ExportLinks { svg: svg.clone() }
                    if svg.trim().is_empty() {
                        Empty { title: "No workflow graph", description: "This run doesn't have a renderable graph yet." }
                    } else {
                        div { class: "runs-graph-canvas", style: format!("overflow:auto; width:{}%; max-width:none;", scale()),
                            img {
                                class: "runs-native-svg",
                                src: "data:image/svg+xml;charset=utf-8,{data_url(svg)}",
                                alt: "Workflow dependency graph; use the stage list for keyboard navigation",
                            }
                        }
                    }
                    StageSidebar { project: project.clone(), run_id: run_id.clone(), stages: page.data.clone() }
                },
            }
        }
    }
}

#[component]
fn ExportLinks(svg: String) -> Element {
    rsx! {
        a { href: "data:image/svg+xml;charset=utf-8,{data_url(&svg)}", download: "workflow.svg", "Download SVG" }
    }
}

#[component]
pub fn StageSidebar(project: String, run_id: String, stages: Vec<Stage>) -> Element {
    let base = format!("{}/stages", run_path(&project, &run_id));
    rsx! {
        aside { class: "runs-stage-sidebar", aria_label: "Stages",
            h2 { "Stages" }
            nav { aria_label: "Workflow links",
                a { href: super::common::legacy_run_path(&project, &run_id, "/logs"), "Run Logs" }
                a { href: super::common::legacy_run_path(&project, &run_id, "/events"), "Run Events" }
                a { href: super::common::legacy_run_path(&project, &run_id, "/artifacts"), "Artifacts" }
                a { href: super::common::legacy_run_path(&project, &run_id, "/settings"), "Run Settings" }
            }
            if stages.is_empty() {
                p { "No stages yet" }
            } else {
                ol {
                    for stage in stages {
                        li { key: "{stage.id}",
                            a { href: format!("{base}/{}", super::client::encode(&stage.id)), aria_label: format!("{} — {}", stage.label(), super::graph::stage_status(&stage.status)),
                                "{stage.label()}"
                            }
                            span { class: "runs-status", "{super::graph::stage_status(&stage.status)}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn StagesScreen(
    project: String,
    api: Api,
    run_id: String,
    stage_id: Option<String>,
    preview: bool,
) -> Element {
    let mut revision = use_signal(|| 0u64);
    let request_api = api.clone();
    let request_project = project.clone();
    let request_run_id = run_id.clone();
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(
        request_api,
        request_project,
        request_run_id,
        refresh,
    )| {
        let _ = refresh;
        async move {
            let stages = request_api
                .stages(&request_project, &request_run_id)
                .await?;
            let questions = request_api
                .questions(&request_project, &request_run_id)
                .await?;
            Ok::<_, ApiError>((stages, questions))
        }
    }));
    let loaded = resource.read();
    rsx! {
        section { class: "runs-stages-screen",
            match &*loaded {
                None => rsx! { Loading { label: "Loading stages" } },
                Some(Err(error)) => rsx! { Failure { title: "Could not load", message: error.to_string(), on_retry: move |_| revision += 1 } },
                Some(Ok((stages, questions))) => {
                    if stages.data.is_empty() {
                        rsx! { Empty { title: "No stages yet", description: "Stages will appear here once the run begins executing." } }
                    } else {
                        match selected_stage(&stages.data, stage_id.as_deref()) {
                            Err(()) => rsx! { Empty { title: "Stage not found", description: "This stage occurrence is not available in this run." } },
                            Ok(selected) => rsx! {
                                StageSidebar { project: project.clone(), run_id: run_id.clone(), stages: stages.data.clone() }
                                if let Some(stage) = selected {
                                    StageActivity {
                                        project: project.clone(), api: api.clone(), run_id: run_id.clone(),
                                        stage: stage.clone(), questions: questions.clone(), preview,
                                        child_stages: stages.data.iter().filter(|child| child.parallel_group_id.as_deref() == Some(stage.id.as_str())).cloned().collect::<Vec<_>>(),
                                    }
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn StageActivity(
    project: String,
    api: Api,
    run_id: String,
    stage: Stage,
    questions: Page<super::model::Question>,
    preview: bool,
    #[props(default)] child_stages: Vec<Stage>,
) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut tab = use_signal(|| stage.primary_tab().to_owned());
    let base = format!("{}/stages", run_path(&project, &run_id));
    let request_api = api.clone();
    let request_project = project.clone();
    let request_run_id = run_id.clone();
    let refresh = revision();
    let events = use_resource(use_reactive!(|(
        request_api,
        request_project,
        request_run_id,
        refresh,
    )| {
        let _ = refresh;
        let _ = tab();
        async move {
            request_api
                .events_all(&request_project, &request_run_id, 1000)
                .await
        }
    }));
    let context_api = api.clone();
    let context_project = project.clone();
    let context_run_id = run_id.clone();
    let context_stage_id = stage.id.clone();
    let context_agent = stage.agent();
    let context = use_resource(use_reactive!(|(
        context_api,
        context_project,
        context_run_id,
        context_stage_id,
        context_agent,
        refresh,
    )| {
        let _ = refresh;
        async move {
            if context_agent {
                Some(
                    context_api
                        .context_window(&context_project, &context_run_id, &context_stage_id)
                        .await,
                )
            } else {
                None
            }
        }
    }));
    rsx! {
        article { class: "runs-stage-activity", aria_label: "Stage activity",
            h2 { "{stage.label()}" }
            div { class: "runs-tabs", role: "tablist", aria_label: "Stage activity views",
                button { r#type: "button", role: "tab", aria_selected: tab() == stage.primary_tab(), onclick: move |_| tab.set(stage.primary_tab().to_owned()), "{stage.primary_tab()}" }
                if stage.agent() {
                    button { r#type: "button", role: "tab", aria_selected: tab() == "Context", onclick: move |_| tab.set("Context".to_owned()), "Context" }
                }
                button { r#type: "button", role: "tab", aria_selected: tab() == "Events", onclick: move |_| tab.set("Events".to_owned()), "Events" }
                button { r#type: "button", role: "tab", aria_selected: tab() == "Debug", onclick: move |_| tab.set("Debug".to_owned()), "Debug" }
            }
            if tab() == "Events" || tab() == "Debug" {
                StageEvents { events: events.read().clone(), on_retry: move |_| revision += 1 }
            } else if tab() == "Children" {
                if child_stages.is_empty() {
                    p { "No child stages yet" }
                } else {
                    ol { aria_label: "Child stages",
                        for child in child_stages {
                            li { key: "{child.id}",
                                a { href: format!("{base}/{}", super::client::encode(&child.id)), "{child.label()}" }
                                span { class: "runs-status", "{super::graph::stage_status(&child.status)}" }
                            }
                        }
                    }
                }
            } else if stage.handler == "human" || preview && !questions.data.is_empty() {
                Questions { project: project.clone(), api: api.clone(), run_id: run_id.clone(), questions, on_answered: move |_| revision += 1 }
            } else if stage.handler == "command" || tab() == "Logs" {
                CommandLogs { project: project.clone(), api: api.clone(), run_id: run_id.clone(), stage_id: stage.id.clone() }
            } else if stage.agent() && tab() == "Context" {
                match &*context.read() {
                    None => rsx! { Loading { label: "Loading context…" } },
                    Some(None) => rsx! {},
                    Some(Some(Err(error))) => rsx! { Failure { title: "Context usage unavailable for this stage.", message: error.to_string(), on_retry: move |_| revision += 1 } },
                    Some(Some(Ok(value))) => rsx! { pre { "{value}" } },
                }
            } else {
                StageEventSummary { events: events.read().clone(), on_retry: move |_| revision += 1 }
                dl {
                    div { dt { "Status" } dd { "{super::graph::stage_status(&stage.status)}" } }
                    div { dt { "Handler" } dd { "{stage.handler}" } }
                    div { dt { "Duration" } dd { {stage.wall_time_ms.map_or("—".to_owned(), super::model::duration)} } }
                    if let Some(resumed) = &stage.resumed_from_stage_id {
                        div { dt { "Resumed from" } dd { "{resumed}" } }
                    }
                    if let Some(visit) = stage.graph_visit {
                        div { dt { "Graph visit" } dd { "{visit}" } }
                    }
                }
            }
        }
    }
}

#[component]
pub fn StageEvents(
    events: Option<Result<EventPage, ApiError>>,
    on_retry: EventHandler<()>,
) -> Element {
    rsx! {
        section { class: "runs-stage-events", aria_label: "Run events",
            match events {
                None => rsx! { Loading { label: "Loading events…" } },
                Some(Err(error)) => rsx! { Failure { title: "Could not load events", message: error.to_string(), on_retry } },
                Some(Ok(page)) if page.data.is_empty() => rsx! { Empty { title: "No events", description: "This run has not recorded any events yet." } },
                Some(Ok(page)) => rsx! {
                    ol {
                        for event in page.data {
                            li { key: "{event.stream_seq}",
                                time { "{event.display_time()}" }
                                if let Some(log_id) = event.log_id() {
                                    span { "{log_id}" }
                                }
                                span { "{event.summary()}" }
                            }
                        }
                    }
                    if page.meta.has_more {
                        p { role: "status", "More events are available. Live following requires the run attach endpoint, which is not mounted." }
                    }
                },
            }
        }
    }
}

#[component]
fn StageEventSummary(
    events: Option<Result<EventPage, ApiError>>,
    on_retry: EventHandler<()>,
) -> Element {
    match events {
        Some(Ok(page)) if !page.data.is_empty() => rsx! {
            p { class: "runs-event-count", "{page.data.len()} recent run events" }
            StageEvents { events: Some(Ok(page)), on_retry }
        },
        Some(Err(error)) => rsx! { StageEvents { events: Some(Err(error)), on_retry } },
        None => rsx! { Loading { label: "Loading events…" } },
        _ => rsx! {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::runs::model::{PageMeta, RunEvent};
    use serde_json::json;

    fn render(fixture: fn(bool) -> Element, agent: bool) -> String {
        let mut dom = VirtualDom::new_with_props(fixture, agent);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn stage_fixture(agent: bool) -> Element {
        let stage = Stage {
            id: "stage@1".to_owned(),
            name: "stage".to_owned(),
            handler: if agent { "agent" } else { "command" }.to_owned(),
            status: "running".to_owned(),
            node_id: String::new(),
            visit: 1,
            wall_time_ms: None,
            usage: Default::default(),
            graph_visit: None,
            resumed_from_stage_id: None,
            parallel_group_id: None,
            parallel_branch_index: None,
        };
        rsx! {
            StageActivity {
                project: "project".to_owned(),
                api: Api::http(),
                run_id: "run".to_owned(),
                stage,
                questions: Page::default(),
                preview: false,
            }
        }
    }

    fn events_fixture(has_more: bool) -> Element {
        let event: RunEvent = serde_json::from_value(json!({
            "run_id": "run",
            "stream_seq": 7,
            "kind": "platform",
            "id": "7",
            "recorded_at": 0,
            "item": {"record": {"kind": "flow.record", "body": {"message": "hello"}}}
        }))
        .unwrap();
        let page = EventPage {
            data: vec![event],
            meta: PageMeta {
                has_more,
                ..PageMeta::default()
            },
            event_contract_version: 6,
        };
        rsx! { StageEvents { events: Some(Ok(page)), on_retry: move |_| {} } }
    }

    #[test]
    fn only_the_three_destructive_actions_require_confirmation() {
        assert_eq!(confirmation_for("delete-confirm"), Some("delete"));
        assert_eq!(confirmation_for("cancel-confirm"), Some("cancel"));
        assert_eq!(confirmation_for("deny-confirm"), Some("deny"));
        assert_eq!(confirmation_for("retry-confirm"), None);
        assert_eq!(confirmation_for("delete"), None);
        assert_eq!(confirmation_for("cancel"), None);
    }

    #[test]
    fn stage_sidebar_keeps_mounted_and_existing_destinations_separate() {
        let stage: Stage = serde_json::from_value(json!({
            "id": "build@1", "name": "build", "handler": "command", "status": "running", "usage": {}
        }))
        .unwrap();
        let fixture = |stage: Stage| -> Element {
            rsx! { StageSidebar { project: "project", run_id: "run@1", stages: vec![stage] } }
        };
        let mut dom = VirtualDom::new_with_props(fixture, stage);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(
            html.contains("/dioxus/factories/project/flow/runs/run%401/stages/build%401"),
            "{html}"
        );
        assert!(
            html.contains("/dioxus/factories/project/runs/run%401/files") == false,
            "{html}"
        );
        assert!(
            html.contains("/dioxus/factories/project/runs/run%401/logs"),
            "{html}"
        );
    }

    #[test]
    fn agent_stage_exposes_context_and_command_stage_does_not() {
        let agent = render(stage_fixture, true);
        assert!(agent.contains("Context"), "{agent}");
        assert!(agent.contains("Events"), "{agent}");
        let command = render(stage_fixture, false);
        assert!(!command.contains(">Context</button>"), "{command}");
    }

    #[test]
    fn stage_events_render_contract_records_and_pagination_state() {
        let html = render(events_fixture, true);
        assert!(html.contains("flow.record #7"), "{html}");
        assert!(html.contains("hello"), "{html}");
        assert!(html.contains("attach endpoint"), "{html}");
        let complete = render(events_fixture, false);
        assert!(!complete.contains("attach endpoint"), "{complete}");
    }
}

#[component]
pub fn UsageScreen(project: String, api: Api, run_id: String) -> Element {
    let mut revision = use_signal(|| 0u64);
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(api, project, run_id, refresh)| {
        let _ = refresh;
        async move { api.usage(&project, &run_id).await }
    }));
    rsx! {
        match &*resource.read() {
            None => rsx! { Loading { label: "Loading usage…" } },
            Some(Err(error)) => rsx! { Failure { title: "Could not load usage", message: error.to_string(), on_retry: move |_| revision += 1 } },
            Some(Ok(usage)) => rsx! { UsageView { usage: usage.clone() } },
        }
    }
}

#[component]
pub fn ChangesScreen(project: String, api: Api, run_id: String) -> Element {
    let mut revision = use_signal(|| 0u64);
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(api, project, run_id, refresh)| {
        let _ = refresh;
        async move { api.files(&project, &run_id).await }
    }));
    rsx! {
        section { class: "runs-changes",
            h2 { "Changes" }
            match &*resource.read() {
                None => rsx! { Loading { label: "Loading changes…" } },
                Some(Err(error)) => rsx! { Failure { title: "Could not load changes", message: error.to_string(), on_retry: move |_| revision += 1 } },
                Some(Ok(page)) if page.data.is_empty() => rsx! { Empty { title: "No changes", description: "This run has not changed any files." } },
                Some(Ok(page)) => rsx! {
                    if page.meta.truncated {
                        Notice { message: "The changed-file list was truncated by the server.".to_owned(), tone: "error" }
                    }
                    if page.meta.degraded {
                        Notice { message: format!("Live diff data is unavailable: {}", page.meta.degraded_reason.as_deref().unwrap_or("the sandbox could not be reached.")), tone: "error" }
                    }
                    for file in &page.data {
                        details { key: "{file.path()}", class: "runs-file-diff",
                            summary { "{file.path()}" }
                            if let Some(message) = file.placeholder() {
                                p { "{message}" }
                            } else if let Some(patch) = &file.unified_patch {
                                pre { "{patch}" }
                            } else {
                                div { class: "runs-diff-columns",
                                    section { h3 { "Before" } pre { {file.old_file.contents.as_deref().unwrap_or("")} } }
                                    section { h3 { "After" } pre { {file.new_file.contents.as_deref().unwrap_or("")} } }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

#[component]
pub fn TimelineScreen(project: String, api: Api, run_id: String, run: Run) -> Element {
    let mut revision = use_signal(|| 0u64);
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(api, project, run_id, refresh)| {
        let _ = refresh;
        async move { api.stages(&project, &run_id).await }
    }));
    rsx! {
        section { class: "runs-timeline", aria_label: "Run timeline",
            h2 { "Timeline" }
            match &*resource.read() {
                None => rsx! { Loading { label: "Loading timeline…" } },
                Some(Err(error)) => rsx! { Failure { title: "Could not load timeline", message: error.to_string(), on_retry: move |_| revision += 1 } },
                Some(Ok(page)) => rsx! {
                    ol {
                        for stage in &page.data {
                            li { key: "{stage.id}", class: "runs-timeline-{timeline_entry(stage).0}",
                                time { {stage.wall_time_ms.map_or("—".to_owned(), super::model::duration)} }
                                h3 { "{stage.label()}" }
                                p { "{timeline_entry(stage).1}" }
                            }
                        }
                    }
                    if run.terminal() {
                        p { class: "runs-timeline-major", "Run {run.status()}" }
                        p { "{page.data.len()} steps recorded." }
                    }
                },
            }
        }
    }
}

const DATA_URL: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn data_url(value: &str) -> String {
    utf8_percent_encode(value, DATA_URL).to_string()
}

enum ActionOutcome {
    Refresh(String),
    Navigate(String, String),
    Deleted,
}

async fn perform_action(
    api: &Api,
    project: &str,
    id: &str,
    action: &str,
) -> Result<ActionOutcome, ApiError> {
    match action {
        "cancel" => {
            let status = api.cancel(project, id).await?;
            Ok(ActionOutcome::Refresh(if status == 202 {
                "Cancellation requested.".to_owned()
            } else {
                "Run cancelled.".to_owned()
            }))
        }
        "retry" => {
            let run = api.retry(project, id).await?;
            let path = run_path(project, &run.id);
            Ok(ActionOutcome::Navigate(
                path,
                "Retry run created.".to_owned(),
            ))
        }
        "archive" => api
            .archive(project, id)
            .await
            .map(|_| ActionOutcome::Refresh("Run archived.".to_owned())),
        "unarchive" => api
            .unarchive(project, id)
            .await
            .map(|_| ActionOutcome::Refresh("Run restored.".to_owned())),
        "approve" => api
            .approve(project, id)
            .await
            .map(|_| ActionOutcome::Refresh("Run approved.".to_owned())),
        "deny" => api
            .deny(project, id, None)
            .await
            .map(|_| ActionOutcome::Refresh("Run denied.".to_owned())),
        "interrupt" => api
            .interrupt(project, id)
            .await
            .map(|_| ActionOutcome::Refresh("Agent interrupted.".to_owned())),
        "preview" => {
            let path = api.preview(project, id, 3000, 3600).await?;
            Ok(ActionOutcome::Navigate(path, "Preview opened.".to_owned()))
        }
        _ => Err(ApiError::http(400, "This run action is not supported.")),
    }
}
