use dioxus::prelude::*;
use serde::Deserialize;

use super::{RunTarget, start::StartRun};
use crate::api;

const EXAMPLE: &str = include_str!("../../../../scarlett-flow/examples/structured.yaml");

#[derive(Deserialize)]
struct PreviewResponse {
    html: String,
}

struct PreviewState {
    project: Signal<String>,
    source: Signal<String>,
    revision: Signal<u64>,
    pending: Signal<bool>,
    result: Signal<Option<Result<String, String>>>,
}

#[component]
pub(super) fn YamlPreview(project: Signal<String>, onselect: EventHandler<RunTarget>) -> Element {
    let mut source = use_signal(|| EXAMPLE.to_owned());
    let mut revision = use_signal(|| 0_u64);
    let mut pending = use_signal(|| false);
    let mut result = use_signal(|| None::<Result<String, String>>);
    rsx! {
        details { id: "native-yaml-editor",
            summary { "Author native workflow YAML and preview" }
            p { id: "native-yaml-help", "Preflight only: this validates and previews YAML for the selected project. It does not start a run or execute any steps. The diagram is static and scripts are disabled." }
            label { r#for: "native-yaml-source", "Workflow YAML source" }
            textarea { id: "native-yaml-source", aria_describedby: "native-yaml-help", rows: 20,
                value: "{source}", oninput: move |event| {
                    source.set(event.value());
                    result.set(None);
                    pending.set(false);
                    if let Some(next) = revision().checked_add(1) { revision.set(next); }
                }
            }
            button { id: "native-yaml-preview", r#type: "button", disabled: pending() || revision() == u64::MAX,
                onclick: move |_| {
                    if pending() { return; }
                    let Some(next) = revision().checked_add(1) else { return; };
                    revision.set(next);
                    result.set(None);
                    pending.set(true);
                    let state = PreviewState { project, source, revision, pending, result };
                    spawn(load_preview(state, project(), source(), next));
                }, "Preview YAML (no execution)"
            }
            if pending() { p { role: "status", "Validating YAML and loading preview…" } }
            StartRun { project, source, ready: matches!(&*result.read(), Some(Ok(_))), onselect }
            match &*result.read() {
                Some(Ok(html)) => rsx! {
                    iframe { id: "native-yaml-diagram", title: "Static native workflow preflight diagram",
                        "sandbox": "", srcdoc: html.as_str(), style: "width: 100%; height: 600px; border: 1px solid currentColor;" }
                },
                Some(Err(message)) => rsx! { p { id: "native-yaml-error", role: "alert", "{message}" } },
                None => rsx! {},
            }
        }
    }
}

async fn load_preview(
    mut state: PreviewState,
    requested_project: String,
    source: String,
    requested_revision: u64,
) {
    let path = format!("/api/flow/{}/preview", api::encode(&requested_project));
    let response =
        api::post::<PreviewResponse>(&path, &serde_json::json!({"source": source})).await;
    if *state.project.peek() != requested_project
        || *state.revision.peek() != requested_revision
        || *state.source.peek() != source
    {
        return;
    }
    state.pending.set(false);
    state.result.set(Some(match response {
        Ok(preview) => Ok(preview.html),
        Err(api::ApiError::Http {
            status: 422,
            message: Some(message),
        }) if !message.trim().is_empty() => Err(format!("YAML preview failed: {message}")),
        Err(api::ApiError::Http { status, .. }) => Err(format!(
            "YAML preview failed: Factory returned HTTP {status}"
        )),
        Err(_) => Err("YAML preview failed: could not read Factory’s response.".to_owned()),
    }));
}
