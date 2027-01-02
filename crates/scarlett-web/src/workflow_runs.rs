mod actions;
mod definition;
mod native;
mod reads;

use dioxus::prelude::*;

use crate::{
    screens::SelectedProject,
    routes::Route,
    ui::{DataTable, Pager, PagerNav, Skeleton, Wording, resource_view, resource_view_state},
};

pub(crate) fn scoped(route: Route) -> Route {
    let project = consume_context::<WorkflowProject>().0;
    route.in_project(&project)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WorkflowProject(pub(crate) String);

#[component]
pub(crate) fn ProjectWorkflows(children: Element) -> Element {
    let selected = use_context::<SelectedProject>();
    let projects = use_resource(crate::api::projects);
    let project = selected.get();
    let Some(project) = project else {
        return rsx! { WorkflowProjectPicker { projects } };
    };
    rsx! {
        for (project, children) in [(project, children)] {
            ProjectScope { key: "{project}", project, {children} }
        }
    }
}

#[component]
pub(crate) fn ProjectScope(project: String, children: Element) -> Element {
    use_context_provider(|| WorkflowProject(project));
    rsx! { {children} }
}

#[component]
fn WorkflowProjectPicker(
    projects: Resource<Result<Vec<crate::api::Project>, crate::api::ApiError>>,
) -> Element {
    let route = use_route::<Route>();
    rsx! {
        main { class: "workflow-history",
            h1 { "Workflows" }
            p { "Choose a project before loading workflows." }
            match &*projects.read() {
                None => rsx! { p { role: "status", "Loading projects…" } },
                Some(Err(error)) => rsx! { p { role: "alert", "{error}" } },
                Some(Ok(projects)) if projects.is_empty() => rsx! { p { "No projects are available." } },
                Some(Ok(projects)) => rsx! {
                    ul { class: "factory-picker-list",
                        for project in projects {
                            li { key: "{project.id}",
                                Link { to: route.clone().in_project(&project.id), "{project.name}" }
                            }
                        }
                    }
                },
            }
        }
    }
}

pub(crate) fn workflow_project() -> WorkflowProject {
    use_context()
}
use reads::{PAGE_SIZE, RunDetail, RunPage, run_detail, run_page, workflows};

pub(super) use definition::WorkflowDefinition;
pub(crate) use reads::WorkflowSegment;

#[component]
pub(crate) fn Workflows(source: Option<String>, workflow_id: Option<WorkflowSegment>) -> Element {
    let source = source.as_deref().unwrap_or("scarlett");
    let child = match (source, workflow_id) {
        ("scarlett", None) => rsx! { NativeWorkflows {} },
        ("run_api", None) => rsx! { crate::screens::workflows::RunApiWorkflows {} },
        ("run_api", workflow_id) => {
            rsx! { crate::screens::workflows::RunApiStart { workflow_id: workflow_id.map(|id| id.as_str().to_owned()) } }
        }
        ("agent_api", None) => rsx! { crate::screens::workflows::AgentApiWorkflows {} },
        _ => return rsx! { main { p { role: "alert", "Unknown workflow source." } } },
    };
    rsx! {
        main { class: "workflow-history",
            Link { to: Route::Home {}, "Back to Scarlett" }
            h1 { "Workflows" }
            nav { aria_label: "Workflow source",
                Link { to: scoped(Route::Workflows { source: None, workflow_id: None }), "Scarlett" }
                Link { to: scoped(Route::Workflows { source: Some("run_api".into()), workflow_id: None }), "Scarlett" }
                Link { to: scoped(Route::Workflows { source: Some("agent_api".into()), workflow_id: None }), "Scarlett" }
            }
            {child}
        }
    }
}

#[component]
fn NativeWorkflows() -> Element {
    let project = workflow_project().0;
    let inspected = project.clone();
    let catalog = use_resource(move || {
        let project = project.clone();
        async move { workflows(&project).await }
    });
    rsx! {
        native::NativeInspector { initial_project: Some(inspected) }
        {resource_view(catalog, Wording { loading: "Loading workflows…", failure: "Could not load workflows" }, |catalog| {
            if catalog.is_empty() {
                return rsx! { p { "No workflows found." } };
            }
            rsx! {
                ul { class: "factory-picker-list",
                    for (workflow_id, workflow) in catalog {
                        li { key: "{workflow_id}",
                            Link {
                                to: scoped(Route::WorkflowDefinition { workflow_id: workflow_id.clone() }),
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

fn definition_route(project: &Option<String>, workflow_id: WorkflowSegment) -> Route {
    match project {
        Some(project_id) => Route::FactoryWorkflowDefinition {
            project_id: project_id.clone(),
            workflow_id,
        },
        None => Route::WorkflowDefinition { workflow_id },
    }
}

fn runs_route(project: &str, workflow_id: WorkflowSegment, page: u32) -> Route {
    Route::WorkflowRuns {
        workflow_id,
        page: (page != 0).then_some(page),
    }
    .in_project(project)
}

#[component]
pub(crate) fn WorkflowRuns(workflow_id: WorkflowSegment, page: Option<u32>) -> Element {
    let page = page.map_or(0, |page| page);
    rsx! {
        for workflow_id in [workflow_id] {
            RunList { key: "{workflow_id}/{page}", workflow_id, page }
        }
    }
}

#[component]
fn RunList(workflow_id: WorkflowSegment, page: u32) -> Element {
    let project = workflow_project().0;
    let runs = use_resource({
        let project = project.clone();
        let resource_workflow_id = workflow_id.clone();
        move || {
            let workflow_id = resource_workflow_id.clone();
            let project = project.clone();
            async move { run_page(&workflow_id, page, &project).await }
        }
    });
    let contents = if runs.state()() == UseResourceState::Pending {
        rsx! { Skeleton { label: "Loading workflow runs…" } }
    } else {
        resource_view(
            runs,
            Wording {
                loading: "Loading workflow runs…",
                failure: "Could not load workflow runs",
            },
            |runs| run_list_contents(&project, &workflow_id, page, runs),
        )
    };
    rsx! {
        main { class: "workflow-history",
            Link { to: scoped(Route::Workflows { source: None, workflow_id: None }), "All workflows" }
            Link { to: scoped(Route::WorkflowDefinition { workflow_id: workflow_id.clone() }), "Workflow definition" }
            h1 { "Workflow runs" }
            p { "Workflow: {workflow_id.as_str()}" }
            {contents}
        }
    }
}

fn run_list_contents(
    project: &str,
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
            let workflow_id = workflow_id.clone();
            let project = project.to_owned();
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
                            to: Route::WorkflowRun { workflow_id: workflow_id.clone(), run_id: run.run_id.clone() }.in_project(project),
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
pub(crate) fn WorkflowRun(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    rsx! {
        for (workflow_id, run_id) in [(workflow_id, run_id)] {
            RunDetails { key: "{workflow_id}/{run_id}", workflow_id, run_id }
        }
    }
}

#[component]
fn RunDetails(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    let project = workflow_project().0;
    rsx! {
        main { class: "workflow-history",
            nav { aria_label: "Workflow history",
                Link { to: runs_route(&project, workflow_id.clone(), 0), "Back to workflow runs" }
                Link { to: scoped(Route::Workflows { source: None, workflow_id: None }), "All workflows" }
            }
            h1 { "Workflow run" }
            dl { class: "workflow-run-meta",
                dt { "Workflow" }
                dd { "{workflow_id.as_str()}" }
                dt { "Run ID" }
                dd { "{run_id.as_str()}" }
            }
            nav { aria_label: "Run screens", class: "flex flex-wrap gap-3",
                Link { to: scoped(Route::RunSandbox { workflow_id: workflow_id.clone(), run_id: run_id.clone(), mode: None }), "Sandbox" }
                Link { to: scoped(Route::RunTerminal { workflow_id: workflow_id.clone(), run_id: run_id.clone(), project: None }), "Terminal" }
            }
            RunMonitor { workflow_id, run_id }
        }
    }
}

#[component]
fn RunMonitor(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    let project = workflow_project().0;
    let mut run = use_resource({
        let (workflow_id, run_id) = (workflow_id.clone(), run_id.clone());
        let resource_project = project.clone();
        move || {
            let (workflow_id, run_id, project) = (
                workflow_id.clone(),
                run_id.clone(),
                resource_project.clone(),
            );
            async move { run_detail(&workflow_id, &run_id, &project).await }
        }
    });
    let poll_run = run;
    use_future(move || async move {
        actions::poll_active_runs(poll_run).await;
    });
    let snapshot = run.read();
    let allowed =
        matches!(&*snapshot, Some(Ok(Some(detail))) if actions::active(detail.status.as_deref()));
    let contents = if run.state()() == UseResourceState::Pending {
        rsx! { Skeleton { label: "Loading workflow run…" } }
    } else {
        resource_view_state(
            &*snapshot,
            run,
            Wording {
                loading: "Loading workflow run…",
                failure: "Could not load workflow run",
            },
            |detail| match detail {
                None => rsx! { p { "Workflow run not found." } },
                Some(detail) => recorded_detail(detail),
            },
        )
    };
    rsx! {
        button { r#type: "button", onclick: move |_| run.restart(), "Refresh run" }
        actions::CancelRun { project, workflow_id, run_id, allowed, on_reload: move |_| run.restart() }
        {contents}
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
    fn workflow_run_deep_link_round_trips_slash_and_literal_percent_in_each_id() -> Result<(), Box<dyn std::error::Error>> {
        let target = Route::WorkflowRun {
            workflow_id: "team/workflow".parse()?,
            run_id: WorkflowSegment::try_from("batch/build%2F?#".to_owned())?,
        };
        let direct = "/workflows/team%252Fworkflow/runs/batch%252Fbuild%25252F%253F%2523";
        assert_eq!(target.to_string(), direct);
        assert_eq!(direct.parse::<Route>().map_err(|error| format!("{error:?}"))?, target);
        assert!(matches!(
            "/workflows/team/workflow/runs/batch/build"
                .parse::<Route>().map_err(|error| format!("{error:?}"))?,
            Route::NotFound { .. }
        ));
        Ok(())
    }

    #[test]
    fn workflow_run_links_keep_a_shared_run_id_scoped_to_its_workflow() -> Result<(), Box<dyn std::error::Error>> {
        for workflow in ["code-agent-input-processor", "code-agent-output-processor"] {
            let direct = format!("/workflows/{workflow}/runs/shared%252Frun");
            let route: Route = direct.parse::<Route>().map_err(|error| format!("{error:?}"))?;
            let Route::WorkflowRun {
                workflow_id,
                run_id,
            } = route
            else {
                return Err(format!("expected run details route, got {route:?}").into());
            };
            assert_eq!(workflow_id.as_str(), workflow);
            assert_eq!(run_id.as_str(), "shared/run");
            assert_eq!(
                runs_route("project", workflow_id, 2).to_string(),
                format!("/factories/project/workflows/{workflow}/runs?page=2")
            );
        }
        Ok(())
    }

    #[test]
    fn factory_workflow_links_keep_the_project_scope() -> Result<(), Box<dyn std::error::Error>> {
        let project = Some("factory-one".to_owned());
        let workflow: WorkflowSegment = "team/workflow".parse()?;
        let run: WorkflowSegment = "batch/build".parse()?;
        assert_eq!(
            definition_route(&project, workflow.clone()).to_string(),
            "/factories/factory-one/workflows/team%252Fworkflow"
        );
        assert_eq!(
            runs_route("factory-one", workflow.clone(), 3).to_string(),
            "/factories/factory-one/workflows/team%252Fworkflow/runs?page=3"
        );
        let target = Route::FactoryWorkflowRun {
            project_id: "factory-one".to_owned(),
            workflow_id: workflow,
            run_id: run,
        };
        let direct = "/factories/factory-one/workflows/team%252Fworkflow/runs/batch%252Fbuild";
        assert_eq!(target.to_string(), direct);
        assert_eq!(direct.parse::<Route>().map_err(|error| format!("{error:?}"))?, target);
        Ok(())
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
