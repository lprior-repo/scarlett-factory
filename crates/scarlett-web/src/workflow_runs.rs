mod actions;
mod definition;
mod native;
mod reads;

use dioxus::prelude::*;

use crate::{
    routes::Route,
    ui::{DataTable, Pager, PagerNav, Wording, resource_view, resource_view_state},
};
use reads::{PAGE_SIZE, RunDetail, RunPage, run_detail, run_page, workflows};

pub(crate) use definition::{FactoryWorkflowDefinition, WorkflowDefinition};
pub(crate) use native::picker::ProjectPicker;
pub(super) use reads::WorkflowSegment;

fn workflows_route(project: &Option<String>) -> Route {
    match project {
        Some(project_id) => Route::FactoryWorkflows {
            project_id: project_id.clone(),
        },
        None => Route::Workflows {},
    }
}

fn definition_route(project: &Option<String>, workflow_id: WorkflowSegment) -> Route {
    match project {
        Some(project_id) => Route::FactoryWorkflowDefinition {
            project_id: project_id.clone(),
            workflow_id,
        },
        None => Route::WorkflowDefinition { workflow_id },
    }
}

fn runs_route(project: &Option<String>, workflow_id: WorkflowSegment, page: u32) -> Route {
    let page = (page != 0).then_some(page);
    match project {
        Some(project_id) => Route::FactoryWorkflowRuns {
            project_id: project_id.clone(),
            workflow_id,
            page,
        },
        None => Route::WorkflowRuns { workflow_id, page },
    }
}

fn run_route(
    project: &Option<String>,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
) -> Route {
    match project {
        Some(project_id) => Route::FactoryWorkflowRun {
            project_id: project_id.clone(),
            workflow_id,
            run_id,
        },
        None => Route::WorkflowRun { workflow_id, run_id },
    }
}

#[component]
pub(super) fn Workflows() -> Element {
    rsx! { WorkflowsScreen { project: None } }
}

#[component]
pub(crate) fn FactoryWorkflows(project_id: String) -> Element {
    let child = rsx! { WorkflowsScreen { project: Some(project_id.clone()) } };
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
fn WorkflowsScreen(project: Option<String>) -> Element {
    let catalog = use_resource({
        let project = project.clone();
        move || {
            let project = project.clone();
            async move { workflows(&project.unwrap_or_default()).await }
        }
    });
    rsx! {
        main { class: "workflow-history",
            match &project {
                Some(project_id) => rsx! {
                    Link { to: Route::FactoryHomePage { project_id: project_id.clone() }, "Back to factory" }
                },
                None => rsx! { Link { to: Route::Home {}, "Back to Scarlett" } },
            }
            h1 { "Workflows" }
            native::NativeInspector { initial_project: project.clone() }
            {resource_view(catalog, Wording { loading: "Loading workflows…", failure: "Could not load workflows" }, |catalog| {
                if catalog.is_empty() {
                    return rsx! { p { "No workflows found." } };
                }
                rsx! {
                    ul { class: "factory-picker-list",
                        for (workflow_id, workflow) in catalog {
                            li { key: "{workflow_id}",
                                Link {
                                    to: definition_route(&project, workflow_id.clone()),
                                    class: "factory-picker-item",
                                    "{workflow.name}"
                                }
                            }
                        }
                    }
                }
            })}
        }
    }
}

#[component]
pub(super) fn WorkflowRuns(workflow_id: WorkflowSegment, page: Option<u32>) -> Element {
    rsx! { WorkflowRunsScreen { workflow_id, page, project: None } }
}

#[component]
pub(crate) fn FactoryWorkflowRuns(
    project_id: String,
    workflow_id: WorkflowSegment,
    page: Option<u32>,
) -> Element {
    let child = rsx! {
        WorkflowRunsScreen {
            workflow_id,
            page,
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
fn WorkflowRunsScreen(
    workflow_id: WorkflowSegment,
    page: Option<u32>,
    project: Option<String>,
) -> Element {
    let page = page.map_or(0, |page| page);
    rsx! {
        for (workflow_id, project) in [(workflow_id, project)] {
            RunList { key: "{workflow_id}/{page}", workflow_id, page, project }
        }
    }
}

#[component]
fn RunList(workflow_id: WorkflowSegment, page: u32, project: Option<String>) -> Element {
    let runs = use_resource({
        let workflow_id = workflow_id.clone();
        move || {
            let workflow_id = workflow_id.clone();
            async move { run_page(&workflow_id, page).await }
        }
    });
    rsx! {
        main { class: "workflow-history",
            Link { to: workflows_route(&project), "All workflows" }
            Link { to: definition_route(&project, workflow_id.clone()), "Workflow definition" }
            h1 { "Workflow runs" }
            p { "Workflow: {workflow_id.as_str()}" }
            {resource_view(runs, Wording { loading: "Loading workflow runs…", failure: "Could not load workflow runs" }, |runs| run_list_contents(&project, &workflow_id, page, runs))}
        }
    }
}

fn run_list_contents(
    project: &Option<String>,
    workflow_id: &WorkflowSegment,
    page: u32,
    runs: &RunPage,
) -> Element {
    let first = u64::from(page) * u64::from(PAGE_SIZE);
    let next = page
        .checked_add(1)
        .filter(|_| first + u64::from(PAGE_SIZE) < runs.total);
    let pager = Pager {
        page,
        has_next: next.is_some(),
        label: "Run pages",
        target: Callback::new({
            let project = project.clone();
            let workflow_id = workflow_id.clone();
            move |page| runs_route(&project, workflow_id.clone(), page)
        }),
    };
    if runs.runs.is_empty() {
        return rsx! {
            div { class: "workflow-history-table",
                p { if page == 0 { "No runs recorded for this workflow." } else { "No runs on this page." } }
                if page > 0 || next.is_some() {
                    PagerNav { pager }
                }
            }
        };
    }
    rsx! {
        DataTable {
            class: "workflow-history-table",
            caption: "Recorded runs",
            columns: vec!["Run ID", "Status", "Created", "Updated"],
            pager,
            for run in &runs.runs {
                tr { key: "{run.run_id}",
                    th { scope: "row",
                        Link {
                            to: run_route(project, workflow_id.clone(), run.run_id.clone()),
                            "{run.run_id.as_str()}"
                        }
                    }
                    td { "{known(&run.snapshot.status)}" }
                    td { "{known(&run.created_at)}" }
                    td { "{known(&run.updated_at)}" }
                }
            }
        }
    }
}

#[component]
pub(super) fn WorkflowRun(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    rsx! {
        for (workflow_id, run_id, project) in [(workflow_id, run_id, None)] {
            RunDetails { key: "{workflow_id}/{run_id}", workflow_id, run_id, project }
        }
    }
}

#[component]
pub(crate) fn FactoryWorkflowRun(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
) -> Element {
    let child = rsx! {
        for (workflow_id, run_id, project) in [(workflow_id, run_id, Some(project_id.clone()))] {
            RunDetails { key: "{workflow_id}/{run_id}", workflow_id, run_id, project }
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
fn RunDetails(
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    project: Option<String>,
) -> Element {
    let project_id = project.clone().or_else(crate::parity::SelectedProject::current);
    rsx! {
        main { class: "workflow-history",
            nav { aria_label: "Workflow history",
                Link { to: runs_route(&project, workflow_id.clone(), 0), "Back to workflow runs" }
                Link { to: workflows_route(&project), "All workflows" }
            }
            h1 { "Workflow run" }
            dl { class: "workflow-run-meta",
                dt { "Workflow" }
                dd { "{workflow_id.as_str()}" }
                dt { "Run ID" }
                dd { "{run_id.as_str()}" }
            }
            nav { aria_label: "Run screens", class: "flex flex-wrap gap-3",
                Link { to: Route::RunSandbox { workflow_id: workflow_id.clone(), run_id: run_id.clone(), mode: None }, "Sandbox" }
                Link { to: Route::RunTerminal { workflow_id: workflow_id.clone(), run_id: run_id.clone(), project: project_id }, "Terminal" }
            }
            RunMonitor { workflow_id, run_id }
        }
    }
}

#[component]
fn RunMonitor(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    let mut run = use_resource({
        let (workflow_id, run_id) = (workflow_id.clone(), run_id.clone());
        move || {
            let (workflow_id, run_id) = (workflow_id.clone(), run_id.clone());
            async move { run_detail(&workflow_id, &run_id).await }
        }
    });
    let poll_run = run;
    use_future(move || async move {
        actions::poll_active_runs(poll_run).await;
    });
    let snapshot = run.read();
    let allowed =
        matches!(&*snapshot, Some(Ok(Some(detail))) if actions::active(detail.status.as_deref()));
    rsx! {
        button { r#type: "button", onclick: move |_| run.restart(), "Refresh run" }
        actions::CancelRun { workflow_id, run_id, allowed, on_reload: move |_| run.restart() }
        {resource_view_state(&*snapshot, run, Wording { loading: "Loading workflow run…", failure: "Could not load workflow run" }, |detail| match detail {
            None => rsx! { p { "Workflow run not found." } },
            Some(detail) => recorded_detail(detail),
        })}
    }
}

fn recorded_detail(detail: &RunDetail) -> Element {
    rsx! {
        dl { class: "workflow-run-meta",
            dt { "Status" }
            dd { "{known(&detail.status)}" }
            dt { "Created" }
            dd { "{known(&detail.created_at)}" }
            dt { "Updated" }
            dd { "{known(&detail.updated_at)}" }
            if let Some(resource) = &detail.resource_id {
                dt { "Resource" }
                dd { "{resource}" }
            }
        }
        for (title, value) in [
            ("Result", &detail.result),
            ("Error", &detail.error),
            ("Input payload", &detail.payload),
            ("Steps", &detail.steps),
        ] {
            if let Some(value) = value {
                section { key: "{title}",
                    h2 { "{title}" }
                    pre { "{value:#}" }
                }
            }
        }
    }
}

fn known(value: &Option<String>) -> &str {
    value
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Not recorded")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_run_deep_link_round_trips_slash_and_literal_percent_in_each_id() {
        let target = Route::WorkflowRun {
            workflow_id: "team/workflow".parse().unwrap(),
            run_id: "batch/build%2F?#".parse().unwrap(),
        };
        let direct = "/workflows/team%2Fworkflow/runs/batch%2Fbuild%252F%3F%23";
        assert_eq!(target.to_string(), direct);
        assert_eq!(direct.parse::<Route>().unwrap(), target);
        assert!(matches!(
            "/workflows/team/workflow/runs/batch/build"
                .parse::<Route>()
                .unwrap(),
            Route::NotFound { .. }
        ));
    }

    #[test]
    fn workflow_run_links_keep_a_shared_run_id_scoped_to_its_workflow() {
        for workflow in ["code-agent-input-processor", "code-agent-output-processor"] {
            let direct = format!("/workflows/{workflow}/runs/shared%2Frun");
            let route: Route = direct.parse().unwrap();
            let Route::WorkflowRun {
                workflow_id,
                run_id,
            } = route
            else {
                panic!("expected run details route")
            };
            assert_eq!(workflow_id.as_str(), workflow);
            assert_eq!(run_id.as_str(), "shared/run");
            assert_eq!(
                runs_route(&None, workflow_id, 2).to_string(),
                format!("/workflows/{workflow}/runs?page=2")
            );
        }
    }

    #[test]
    fn factory_workflow_links_keep_the_project_scope() {
        let project = Some("factory-one".to_owned());
        let workflow: WorkflowSegment = "team/workflow".parse().unwrap();
        let run: WorkflowSegment = "batch/build".parse().unwrap();
        assert_eq!(
            workflows_route(&project).to_string(),
            "/factories/factory-one/workflows"
        );
        assert_eq!(
            definition_route(&project, workflow.clone()).to_string(),
            "/factories/factory-one/workflows/team%2Fworkflow"
        );
        assert_eq!(
            runs_route(&project, workflow.clone(), 0).to_string(),
            "/factories/factory-one/workflows/team%2Fworkflow/runs"
        );
        assert_eq!(
            runs_route(&project, workflow.clone(), 3).to_string(),
            "/factories/factory-one/workflows/team%2Fworkflow/runs?page=3"
        );
        let target = run_route(&project, workflow, run);
        let direct = "/factories/factory-one/workflows/team%2Fworkflow/runs/batch%2Fbuild";
        assert_eq!(target.to_string(), direct);
        assert_eq!(direct.parse::<Route>().unwrap(), target);
    }

    #[test]
    fn empty_workflow_status_is_displayed_as_not_recorded() {
        assert_eq!(known(&Some(String::new())), "Not recorded");
        assert_eq!(known(&None), "Not recorded");
        assert_eq!(known(&Some("failed".into())), "failed");
    }

    #[test]
    fn whitespace_only_workflow_cells_are_displayed_as_not_recorded() {
        assert_eq!(known(&Some("   ".into())), "Not recorded");
        assert_eq!(known(&Some("\t\n".into())), "Not recorded");
        assert_eq!(known(&Some("\u{2003}".into())), "Not recorded");
        assert_eq!(
            known(&Some("2026-12-31T00:00:00Z".into())),
            "2026-12-31T00:00:00Z"
        );
        assert_eq!(known(&Some(" failed ".into())), " failed ");
    }
}
