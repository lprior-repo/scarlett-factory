use dioxus::prelude::*;

#[cfg(test)]
mod tests;

use crate::{
    screens::runs::{
        client::Api as RunsApi,
        common::{Empty, Failure, Loading},
        model::{ListQuery, Run},
    },
    screens::administration::{self, PlatformClient},
    routes::{Route, board_route},
    shell::FactoryShellData,
};

const RECENT_RUNS: u64 = 6;

#[component]
pub(crate) fn Home(project_id: String) -> Element {
    let shell = use_context::<FactoryShellData>();
    let mut revision = use_signal(|| 0_u64);
    let mut notice = use_signal(|| None::<String>);
    let runs_api = use_hook(RunsApi::http);
    let resource_api = runs_api.clone();
    let runs_project = project_id.clone();
    let runs_revision = revision();
    let runs = use_resource(use_reactive!(|(resource_api, runs_project, runs_revision)| {
        let _ = runs_revision;
        let query = ListQuery {
            limit: RECENT_RUNS,
            ..ListQuery::default()
        };
        async move { resource_api.list_runs(&runs_project, &query).await }
    }));
    let loaded = match &*shell.read() {
        Some(Ok((project, catalog))) if project.id == project_id => {
            Some((project.clone(), catalog.clone()))
        }
        _ => None,
    };
    let Some((project, catalog)) = loaded else {
        return rsx! {
            main { class: "factory-home", p { role: "status", "Loading factory…" } }
        };
    };
    let runs_snapshot = runs.read();
    rsx! {
        main { class: "factory-home",
            h1 { "{project.name}" }
            nav { class: "factory-home-actions", aria_label: "Factory actions",
                Link { to: Route::Start { project_id: project_id.clone(), workflow_id: None }, "Start a run" }
                Link { to: Route::AskRunApi { project_id: project_id.clone(), run_id: None }, "Ask Scarlett" }
                Link { to: Route::ChatsNew { project_id: project_id.clone() }, "New chat" }
                Link { to: Route::Attention { project_id: project_id.clone() }, "Attention" }
            }
            if !catalog.boards.is_empty() {
                nav { class: "factory-home-boards", aria_label: "Factory boards",
                    ul {
                        for board in catalog.boards.iter() {
                            li { key: "{board.id}",
                                Link { to: board_route(&project.id, &board.id, None), "{board.title}" }
                            }
                        }
                    }
                }
            }
            if let Some(message) = notice() {
                p { role: "status", aria_live: "polite", "{message}" }
            }
            section { class: "factory-home-runs",
                div { class: "factory-home-section-header",
                    h2 { "Recent runs" }
                    button { r#type: "button", onclick: move |_| revision += 1, "Refresh" }
                    Link { to: Route::ParityRuns { project_id: project_id.clone(), query: String::new() }, "All runs" }
                }
                match &*runs_snapshot {
                    None => rsx! { Loading { label: "Loading recent runs…" } },
                    Some(Err(error)) => rsx! { Failure {
                        title: "Couldn't load recent runs",
                        message: error.to_string(),
                        on_retry: move |_| revision += 1,
                    } },
                    Some(Ok(page)) if page.data.is_empty() => rsx! {
                        Empty { title: "No runs yet", description: "Start a run to see it here." }
                    },
                    Some(Ok(page)) => rsx! {
                        ul { class: "factory-home-run-list",
                            for run in page.data.iter().cloned() {
                                RecentRun {
                                    key: "{run.id}",
                                    project_id: project_id.clone(),
                                    api: runs_api.clone(),
                                    run,
                                    on_refresh: move |_| revision += 1,
                                    on_notice: move |message| notice.set(Some(message)),
                                }
                            }
                        }
                    },
                }
            }
            SystemPanel { project_id: project_id.clone() }
        }
    }
}

#[component]
fn RecentRun(
    project_id: String,
    api: RunsApi,
    run: Run,
    on_refresh: EventHandler<()>,
    on_notice: EventHandler<String>,
) -> Element {
    let id = run.id.clone();
    let title = if run.title.trim().is_empty() {
        run.id.clone()
    } else {
        run.title.clone()
    };
    let status = run.status().to_owned();
    let workflow = run.workflow_name();
    let needs_approval = run.needs_approval();
    let can_retry = run.can_retry();
    let can_cancel = run.can_cancel();
    rsx! {
        li { class: "factory-home-run",
            Link { to: Route::RunDetail { project_id: project_id.clone(), run_id: id.clone(), query: String::new() }, "{title}" }
            span { class: "factory-home-run-status", "{status}" }
            span { class: "factory-home-run-workflow", "{workflow}" }
            if needs_approval {
                span { class: "factory-home-run-approval", "Approval needed" }
            }
            div { role: "group", aria_label: "Actions for {title}",
                if can_retry {
                    RunActionButton {
                        project_id: project_id.clone(),
                        api: api.clone(),
                        run_id: id.clone(),
                        action: "retry",
                        label: "Retry",
                        on_refresh: on_refresh.clone(),
                        on_notice: on_notice.clone(),
                    }
                }
                if can_cancel {
                    RunActionButton {
                        project_id,
                        api,
                        run_id: id,
                        action: "cancel",
                        label: "Cancel",
                        on_refresh: on_refresh.clone(),
                        on_notice: on_notice.clone(),
                    }
                }
            }
        }
    }
}

#[component]
fn RunActionButton(
    project_id: String,
    api: RunsApi,
    run_id: String,
    action: &'static str,
    label: &'static str,
    on_refresh: EventHandler<()>,
    on_notice: EventHandler<String>,
) -> Element {
    rsx! {
        button { r#type: "button", onclick: move |_| {
            let api = api.clone();
            let project_id = project_id.clone();
            let run_id = run_id.clone();
            spawn(async move {
                let message = perform_action(&api, &project_id, &run_id, action)
                    .await
                    .unwrap_or_else(|message| message);
                on_notice.call(message);
                on_refresh.call(());
            });
        }, "{label}" }
    }
}

async fn perform_action(
    api: &RunsApi,
    project: &str,
    id: &str,
    action: &str,
) -> Result<String, String> {
    match action {
        "retry" => api.retry(project, id).await.map(|_| "Run retried.".to_owned()),
        "cancel" => api
            .cancel(project, id)
            .await
            .map(|_| "Cancellation requested.".to_owned()),
        _ => return Err("Unknown run action.".to_owned()),
    }
    .map_err(|error| error.to_string())
}

#[component]
fn SystemPanel(project_id: String) -> Element {
    let mut revision = use_signal(|| 0_u64);
    let info = use_resource(move || {
        let _ = revision();
        let client = administration::HttpPlatformClient;
        let project_id = project_id.clone();
        async move { client.system_info(&project_id).await }
    });
    let snapshot = info.read();
    rsx! {
        section { class: "factory-home-system",
            h2 { "System" }
            match &*snapshot {
                None => rsx! { p { role: "status", "Loading system info…" } },
                Some(Err(error)) => rsx! {
                    p { role: "alert", "{error.message}" }
                    button { r#type: "button", onclick: move |_| revision += 1, "Retry" }
                },
                Some(Ok(info)) => rsx! {
                    dl {
                        dt { "Scarlett version" }
                        dd { "{info.version.as_deref().unwrap_or(\"Unknown\")}" }
                        dt { "Operating system" }
                        dd { "{info.os.as_deref().unwrap_or(\"unknown\")}" }
                        dt { "Architecture" }
                        dd { "{info.arch.as_deref().unwrap_or(\"unknown\")}" }
                        dt { "Uptime" }
                        dd {
                            if let Some(seconds) = info.uptime_secs {
                                "{administration::format::format_duration_secs(seconds as f64)}"
                            } else {
                                "Unknown"
                            }
                        }
                    }
                },
            }
        }
    }
}
