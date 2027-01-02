use crate::api::{self, PROJECTS, encode};
use crate::shell::ErrorNotice;
use dioxus::prelude::*;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Snapshot { runs: Vec<Run> }

#[derive(Deserialize)]
struct Run {
    request: String,
    package: String,
    tree: String,
    base: String,
    at: String,
    steps: Vec<Step>,
    passed: bool,
}

impl Run {
    fn state(&self) -> &'static str {
        if self.steps.iter().any(|s| s.status == "unavailable") { "Unavailable" }
        else if self.steps.iter().any(|s| s.status == "failed") { "Failed" }
        else if self.passed { "Passed" } else { "Incomplete" }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    step: String,
    status: String,
    duration_ms: u64,
    diagnostic: Option<String>,
    target: Option<String>,
    counts: BTreeMap<String, u64>,
}

#[component]
pub(crate) fn RustGates(project_id: String, card_id: String, revision: u64) -> Element {
    let mut results = use_resource(use_reactive!(|(project_id, card_id, revision)| async move {
        let _ = revision;
        let url = format!("{PROJECTS}/{}/work-items/{}/rust-gates", encode(&project_id), encode(&card_id));
        api::get_project::<Snapshot>(&url, &project_id).await
    }));
    let data = results.read();
    rsx! {
        section { aria_label: "Rust candidate verification",
            h3 { "Rust verification" }
            button { r#type: "button", onclick: move |_| results.restart(), "Refresh checks" }
            match &*data {
                None => rsx! { p { "Loading checks…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: format!("Rust checks unavailable: {error}") } },
                Some(Ok(snapshot)) if snapshot.runs.is_empty() => rsx! { p { "No Rust candidates checked yet." } },
                Some(Ok(snapshot)) => rsx! {
                    for (i, run) in snapshot.runs.iter().enumerate() {
                        details { key: "{run.request}", open: i == 0,
                            summary { "{run.package} · {run.state()} · {run.at}" }
                            p { "Candidate " code { "{run.tree}" } " against " code { "{run.base}" } }
                            ol {
                                for step in &run.steps {
                                    li {
                                        strong { {step.step.replace('_', " ")} }
                                        if let Some(target) = &step.target { code { " {target}" } }
                                        span { " — " {step.status.replace('_', " ")} " · {step.duration_ms} ms" }
                                        for (name, value) in &step.counts { span { " · {name}: {value}" } }
                                        if let Some(text) = &step.diagnostic { p { "{text}" } }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}
