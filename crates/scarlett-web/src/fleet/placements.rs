use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api::{self, PROJECTS, encode}, shell::ErrorNotice, ui::{StatusBadge, Tone}};

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Snapshot {
    configured: bool,
    workers: Vec<Worker>,
    grants: Vec<Grant>,
    decisions: Vec<Decision>,
    timings: Vec<Timing>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Worker {
    id: String,
    roles: Vec<String>,
    toolchains: Vec<String>,
    locality: Option<String>,
    cpu_cores: i32,
    memory_bytes: i64,
    disk_bytes: i64,
    vram_bytes: Option<i64>,
    gpu_slots: i32,
    builds: i32,
    max_active: i32,
    available: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Grant {
    id: String,
    card: String,
    title: Option<String>,
    worker: String,
    phase: String,
    builds: i32,
    gpu_slots: i32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Decision {
    card: String,
    title: Option<String>,
    worker: Option<String>,
    placed: bool,
    reason: String,
    cost_microusd: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Timing {
    phase: String,
    count: i64,
    median_ms: i64,
}

fn size(bytes: i64) -> String {
    format!("{} GiB", bytes / (1 << 30))
}

fn name(title: Option<&String>, card: &str) -> String {
    title.cloned().unwrap_or_else(|| card.to_owned())
}

fn cost(value: Option<i64>) -> String {
    value.map_or_else(|| "Not priced".into(), |value| format!("${:.4}", value as f64 / 1_000_000.0))
}

fn list(values: &[String]) -> String {
    if values.is_empty() { "None listed".into() } else { values.join(", ") }
}

#[component]
pub(super) fn Placements(project_id: String, refresh: u64) -> Element {
    let snapshot = use_resource(use_reactive!(|project_id, refresh| async move {
        let _refresh = refresh;
        api::get_project::<Snapshot>(&format!("{PROJECTS}/{}/fleet", encode(&project_id)), &project_id).await
    }));
    let data = snapshot.read();
    rsx! {
        section { class: "fleet-placements", aria_labelledby: "fleet-placements-heading",
            h2 { id: "fleet-placements-heading", "Workers and placement" }
            match &*data {
                None => rsx! { p { role: "status", "Loading workers…" } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                Some(Ok(data)) => rsx! {
                    if !data.configured { p { class: "muted", "No fleet lane is configured for this project." } }
                    h3 { "Workers" }
                    if data.workers.is_empty() { p { class: "muted", "No worker has reported yet." } } else {
                        table {
                            thead { tr { th { "Worker" } th { "State" } th { "Roles" } th { "Toolchains" } th { "Capacity" } } }
                            tbody { for worker in &data.workers { tr { key: "{worker.id}",
                                td { "{worker.id}" if let Some(place) = &worker.locality { " ({place})" } }
                                td { if worker.available { StatusBadge { tone: Tone::Good, label: "Available" } } else { StatusBadge { tone: Tone::Warning, label: "Unavailable" } } }
                                td { "{list(&worker.roles)}" }
                                td { "{list(&worker.toolchains)}" }
                                td { "{worker.max_active} active, {worker.builds} builds, {worker.gpu_slots} GPU slots, {worker.cpu_cores} CPU, {size(worker.memory_bytes)} RAM, {size(worker.disk_bytes)} disk"
                                    if let Some(vram) = worker.vram_bytes { ", {size(vram)} VRAM" } }
                            } } }
                        }
                    }
                    h3 { "Current grants" }
                    if data.grants.is_empty() { p { class: "muted", "Nothing is running." } } else {
                        table {
                            thead { tr { th { "Work" } th { "Worker" } th { "Doing" } th { "Holding" } } }
                            tbody { for grant in &data.grants { tr { key: "{grant.id}",
                                td { {name(grant.title.as_ref(), &grant.card)} }
                                td { "{grant.worker}" }
                                td { "{grant.phase}" }
                                td { "{grant.builds} builds, {grant.gpu_slots} GPU slots" }
                            } } }
                        }
                    }
                    h3 { "Why work was placed or is waiting" }
                    if data.decisions.is_empty() { p { class: "muted", "No placement decisions yet." } } else {
                        table {
                            thead { tr { th { "Work" } th { "Result" } th { "Reason" } th { "Worker" } th { "Estimated cost" } } }
                            tbody { for item in &data.decisions { tr { key: "{item.card}",
                                td { {name(item.title.as_ref(), &item.card)} }
                                td { if item.placed { StatusBadge { tone: Tone::Good, label: "Placed" } } else { StatusBadge { tone: Tone::Warning, label: "Waiting" } } }
                                td { "{item.reason}" }
                                td { {item.worker.as_deref().unwrap_or("None")} }
                                td { {cost(item.cost_microusd)} }
                            } } }
                        }
                    }
                    if !data.timings.is_empty() {
                        h3 { "Time spent in the last day" }
                        dl { class: "fleet-stats",
                            for timing in &data.timings { div { key: "{timing.phase}",
                                dt { "{timing.phase}" } dd { "{timing.median_ms} ms median over {timing.count}" }
                            } }
                        }
                    }
                },
            }
        }
    }
}
