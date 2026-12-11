use std::collections::HashMap;

use dioxus::prelude::*;
use serde::Deserialize;

use crate::card_metadata::Item;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct StageEntry {
    pub stage: String,
    #[serde(rename = "enteredAt")]
    pub entered_at: String,
    #[serde(rename = "exitedAt")]
    pub exited_at: Option<String>,
    pub by: String,
    #[serde(rename = "exitedBy")]
    pub exited_by: Option<String>,
}

#[component]
pub(super) fn CardTimeline(latest: ReadSignal<Option<Item>>) -> Element {
    let latest = latest.read();
    let Some(item) = latest.as_ref() else {
        return rsx! {};
    };
    let entries = &item.stage_history;
    if entries.is_empty() {
        return rsx! {
            p { class: "muted", "data-testid": "card-timeline-empty", "No stage history yet." }
        };
    }
    let mut visits = HashMap::<&str, usize>::new();
    rsx! {
        section { class: "card-timeline", "data-testid": "card-timeline", "aria-label": "Stage history",
            h3 { "Stage history" }
            ol {
                for (index, entry) in entries.iter().enumerate() {
                    {
                        let current = entry.exited_at.is_none();
                        let state = if current { "current" } else { "exited" };
                        let count = visits.entry(entry.stage.as_str()).or_default();
                        *count += 1;
                        let visit = *count;
                        let entered_by = actor(&entry.by);
                        let exited_by = entry.exited_by.as_deref().and_then(actor);
                        let key = format!("{index}:{}:{}", entry.stage, entry.entered_at);
                        rsx! {
                            li { key: "{key}", class: "card-timeline-entry", "data-testid": "card-timeline-entry",
                                "data-stage": "{entry.stage}", "data-state": "{state}", "data-visit": "{visit}",
                                div { class: "card-timeline-head",
                                    strong { class: "card-timeline-stage", "data-testid": "card-timeline-stage", "{entry.stage}" }
                                    if visit > 1 { span { class: "muted", "Visit {visit}" } }
                                    if current {
                                        span { class: "badge", "data-testid": "card-timeline-current", "Current" }
                                    }
                                }
                                p { class: "card-timeline-entered", "data-testid": "card-timeline-entered",
                                    "Entered "
                                    time { datetime: "{entry.entered_at}", "{entry.entered_at}" }
                                    if let Some(by) = entered_by { " by {by}" }
                                }
                                if let Some(at) = &entry.exited_at {
                                    p { class: "card-timeline-exited", "data-testid": "card-timeline-exited",
                                        "Exited "
                                        time { datetime: "{at}", "{at}" }
                                        if let Some(by) = exited_by { " by {by}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn actor(by: &str) -> Option<&str> {
    Some(by).filter(|by| !by.is_empty())
}
