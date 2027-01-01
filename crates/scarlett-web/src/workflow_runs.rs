mod actions;
mod definition;
mod native;
mod reads;

use dioxus::prelude::*;

use crate::{routes::Route, shell::ErrorNotice};
use reads::{PAGE_SIZE, RunDetail, RunPage, run_detail, run_page, workflows};

pub(super) use definition::WorkflowDefinition;
pub(super) use reads::WorkflowSegment;

#[component]
pub(super) fn Workflows() -> Element {
    let catalog = use_resource(workflows);
    rsx! {
        main { class: "workflow-history",
            Link { to: Route::Home {}, "Back to Scarlett" }
            h1 { "Workflows" }
            native::NativeInspector {}
            match &*catalog.read() {
                None => rsx! { p { role: "status", "Loading workflows…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load workflows: {error}") } },
                Some(Ok(catalog)) if catalog.is_empty() => rsx! { p { "No workflows found." } },
                Some(Ok(catalog)) => rsx! {
                    ul { class: "factory-picker-list",
                        for (workflow_id, workflow) in catalog {
                            li { key: "{workflow_id}",
                                Link {
                                    to: Route::WorkflowDefinition { workflow_id: workflow_id.clone() },
                                    class: "factory-picker-item",
                                    "{workflow.name}"
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

fn runs_route(workflow_id: WorkflowSegment, page: u32) -> Route {
    Route::WorkflowRuns {
        workflow_id,
        page: (page != 0).then_some(page),
    }
}

#[component]
pub(super) fn WorkflowRuns(workflow_id: WorkflowSegment, page: Option<u32>) -> Element {
    let page = page.map_or(0, |page| page);
    rsx! {
        for workflow_id in [workflow_id] {
            RunList { key: "{workflow_id}/{page}", workflow_id, page }
        }
    }
}

#[component]
fn RunList(workflow_id: WorkflowSegment, page: u32) -> Element {
    let runs = use_resource({
        let workflow_id = workflow_id.clone();
        move || {
            let workflow_id = workflow_id.clone();
            async move { run_page(&workflow_id, page).await }
        }
    });
    rsx! {
        main { class: "workflow-history",
            Link { to: Route::Workflows {}, "All workflows" }
            Link { to: Route::WorkflowDefinition { workflow_id: workflow_id.clone() }, "Workflow definition" }
            h1 { "Workflow runs" }
            p { "Workflow: {workflow_id.as_str()}" }
            match &*runs.read() {
                None => rsx! { p { role: "status", "Loading workflow runs…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load workflow runs: {error}") } },
                Some(Ok(runs)) => run_list_contents(&workflow_id, page, runs),
            }
        }
    }
}

fn run_list_contents(workflow_id: &WorkflowSegment, page: u32, runs: &RunPage) -> Element {
    let first = u64::from(page) * u64::from(PAGE_SIZE);
    let next = page
        .checked_add(1)
        .filter(|_| first + u64::from(PAGE_SIZE) < runs.total);
    rsx! {
        div { class: "workflow-history-table",
            if runs.runs.is_empty() {
                p { if page == 0 { "No runs recorded for this workflow." } else { "No runs on this page." } }
            } else {
                table { class: "overview-table",
                    caption { "Recorded runs" }
                    thead { tr {
                        th { scope: "col", "Run ID" }
                        th { scope: "col", "Status" }
                        th { scope: "col", "Created" }
                        th { scope: "col", "Updated" }
                    } }
                    tbody {
                        for run in &runs.runs {
                            tr { key: "{run.run_id}",
                                th { scope: "row",
                                    Link {
                                        to: Route::WorkflowRun { workflow_id: workflow_id.clone(), run_id: run.run_id.clone() },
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
            if page > 0 || next.is_some() {
                nav { aria_label: "Run pages",
                    if let Some(previous) = page.checked_sub(1) {
                        Link { to: runs_route(workflow_id.clone(), previous), "Previous page" }
                    }
                    if let Some(next) = next {
                        Link { to: runs_route(workflow_id.clone(), next), "Next page" }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn WorkflowRun(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    rsx! {
        for (workflow_id, run_id) in [(workflow_id, run_id)] {
            RunDetails { key: "{workflow_id}/{run_id}", workflow_id, run_id }
        }
    }
}

#[component]
fn RunDetails(workflow_id: WorkflowSegment, run_id: WorkflowSegment) -> Element {
    rsx! {
        main { class: "workflow-history",
            nav { aria_label: "Workflow history",
                Link { to: runs_route(workflow_id.clone(), 0), "Back to workflow runs" }
                Link { to: Route::Workflows {}, "All workflows" }
            }
            h1 { "Workflow run" }
            dl { class: "workflow-run-meta",
                dt { "Workflow" }
                dd { "{workflow_id.as_str()}" }
                dt { "Run ID" }
                dd { "{run_id.as_str()}" }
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
    use_future(move || async move {
        actions::poll_active_runs(run).await;
    });
    let response = run.read();
    let allowed =
        matches!(&*response, Some(Ok(Some(detail))) if actions::active(detail.status.as_deref()));
    rsx! {
        button { r#type: "button", onclick: move |_| run.restart(), "Refresh run" }
        actions::CancelRun { workflow_id, run_id, allowed, on_reload: move |_| run.restart() }
        match &*response {
            None => rsx! { p { role: "status", "Loading workflow run…" } },
            Some(Ok(None)) => rsx! { p { "Workflow run not found." } },
            Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load workflow run: {error}") } },
            Some(Ok(Some(detail))) => recorded_detail(detail),
        }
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
                runs_route(workflow_id, 2).to_string(),
                format!("/workflows/{workflow}/runs?page=2")
            );
        }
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
