use dioxus::prelude::*;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;

use crate::{
    ErrorNotice,
    api::{self, ApiError},
};

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');
/// The error both build routes answer with when the provider keeps no history.
const NO_BUILDS: &str = "no_builds";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum BuildStatus {
    Pending,
    Building,
    Ready,
    Failed,
    #[serde(other)]
    Unknown,
}

impl BuildStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Building => "Building",
            Self::Ready => "Ready",
            Self::Failed => "Failed",
            Self::Unknown => "Unknown status",
        }
    }
}

/// One environment template build. Matches `environmentBuildSchema` in the vendored
/// `routes/contracts.js`; the server redacts `error` and `logs` before sending them.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct EnvironmentBuild {
    build_id: String,
    status: BuildStatus,
    template_id: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    error: Option<String>,
    logs: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct BuildList {
    builds: Vec<EnvironmentBuild>,
}

#[derive(Deserialize)]
struct BuildResponse {
    build: EnvironmentBuild,
}

fn builds_path(project_id: &str) -> String {
    format!(
        "/web/factory/projects/{}/environment/builds",
        utf8_percent_encode(project_id, URI_COMPONENT)
    )
}

fn build_path(project_id: &str, build_id: &str) -> String {
    format!(
        "{}/{}",
        builds_path(project_id),
        utf8_percent_encode(build_id, URI_COMPONENT)
    )
}

/// Returns the project id with the result so a stale load for a previous project
/// is never shown for the current one.
async fn load_builds(project_id: String) -> (String, Result<Vec<EnvironmentBuild>, ApiError>) {
    let result = api::get::<BuildList>(&builds_path(&project_id))
        .await
        .map(|list| list.builds);
    (project_id, result)
}

async fn load_build(project_id: String, build_id: String) -> Result<EnvironmentBuild, ApiError> {
    Ok(
        api::get::<BuildResponse>(&build_path(&project_id, &build_id))
            .await?
            .build,
    )
}

/// Read-only build history for one factory's environment.
#[component]
pub(super) fn EnvironmentBuildHistory(project_id: String) -> Element {
    let builds = use_resource(use_reactive!(|project_id| async move {
        load_builds(project_id).await
    }));
    match &*builds.read() {
        Some((loaded_for, Ok(list))) if *loaded_for == project_id => rsx! {
            BuildBrowser {
                key: "{project_id}",
                project_id: project_id.clone(),
                builds: list.clone(),
            }
        },
        Some((
            loaded_for,
            Err(ApiError::Http {
                status: 404,
                message: Some(message),
            }),
        )) if *loaded_for == project_id && message.as_str() == NO_BUILDS => {
            rsx! {
                section { class: "settings-group", "aria-labelledby": "settings-build-history",
                    h2 { id: "settings-build-history", "Build history" }
                    p { role: "status", "This factory keeps no build history." }
                }
            }
        }
        Some((loaded_for, Err(error))) if *loaded_for == project_id => {
            rsx! { ErrorNotice { message: error.to_string() } }
        }
        _ => rsx! { p { role: "status", "Loading build history…" } },
    }
}

#[component]
fn BuildBrowser(project_id: String, builds: Vec<EnvironmentBuild>) -> Element {
    let selected = use_signal(|| None::<String>);
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-build-history",
            h2 { id: "settings-build-history", "Build history" }
            p { class: "muted", "Read-only. Environment template builds, newest first." }
            if builds.is_empty() {
                p { role: "status", "No builds yet." }
            } else {
                ul { class: "build-history-list",
                    for build in builds.iter() {
                        BuildRow {
                            key: "{build.build_id}",
                            entry: build.clone(),
                            selected,
                        }
                    }
                }
            }
            if let Some(build_id) = selected() {
                BuildDetail {
                    key: "{project_id}/{build_id}",
                    project_id: project_id.clone(),
                    build_id,
                }
            }
        }
    }
}

#[component]
fn BuildRow(entry: EnvironmentBuild, selected: Signal<Option<String>>) -> Element {
    let build = entry;
    let pressed = selected().as_deref() == Some(build.build_id.as_str());
    let mut selected = selected;
    let build_id = build.build_id.clone();
    rsx! {
        li {
            button {
                r#type: "button",
                "aria-pressed": "{pressed}",
                onclick: move |_| selected.set(Some(build_id.clone())),
                "{build.build_id}"
            }
            span { class: "muted", " {build.status.label()}" }
            if let Some(started) = build.started_at.as_deref() {
                span { class: "muted", " started {started}" }
            }
        }
    }
}

#[component]
fn BuildDetail(project_id: String, build_id: String) -> Element {
    let detail = use_resource(use_reactive!(|(project_id, build_id)| async move {
        load_build(project_id, build_id).await
    }));
    match &*detail.read() {
        Some(Ok(build)) => rsx! { BuildDetails { entry: build.clone() } },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        None => rsx! { p { role: "status", "Loading build…" } },
    }
}

#[component]
fn BuildDetails(entry: EnvironmentBuild) -> Element {
    let build = entry;
    let logs_text = build.logs.as_ref().map(|lines| lines.join("\n"));
    let template = build.template_id.as_deref().unwrap_or("Unavailable");
    let started = build.started_at.as_deref().unwrap_or("Unavailable");
    let finished = build.finished_at.as_deref().unwrap_or("Unavailable");
    rsx! {
        section { class: "build-history-detail", "aria-label": "Build details",
            h3 { "Build details" }
            dl {
                dt { "Build ID" }
                dd { "{build.build_id}" }
                dt { "Status" }
                dd { "{build.status.label()}" }
                dt { "Template" }
                dd { "{template}" }
                dt { "Started" }
                dd { "{started}" }
                dt { "Finished" }
                dd { "{finished}" }
            }
            if let Some(error) = build.error.as_deref() {
                p { class: "error", role: "alert", "{error}" }
            }
            match logs_text {
                Some(text) if text.is_empty() => rsx! { p { class: "muted", "No logs." } },
                Some(text) => rsx! { pre { class: "build-history-logs", "{text}" } },
                None => rsx! { p { class: "muted", "Logs unavailable." } },
            }
        }
    }
}
