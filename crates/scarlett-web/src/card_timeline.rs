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

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(from = "Vec<serde_json::Value>")]
pub(super) struct StageHistory {
    pub(super) entries: Vec<StageEntry>,
    pub(super) omitted: usize,
}

impl From<Vec<serde_json::Value>> for StageHistory {
    fn from(raw: Vec<serde_json::Value>) -> Self {
        let total = raw.len();
        let entries: Vec<StageEntry> = raw
            .into_iter()
            .filter(serde_json::Value::is_object)
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect();
        Self {
            omitted: total - entries.len(),
            entries,
        }
    }
}

#[component]
pub(super) fn CardTimeline(latest: ReadSignal<Option<Item>>) -> Element {
    let latest = latest.read();
    let Some(item) = latest.as_ref() else {
        return rsx! {};
    };
    let entries = &item.stage_history.entries;
    let omitted = item.stage_history.omitted;
    if entries.is_empty() && omitted == 0 {
        return rsx! {
            p { class: "muted", "data-testid": "card-timeline-empty", "No stage history yet." }
        };
    }
    let mut visits = HashMap::<&str, usize>::new();
    rsx! {
        section { class: "card-timeline", "data-testid": "card-timeline", "aria-label": "Stage history",
            h3 { "Stage history" }
            if omitted > 0 {
                p { role: "status", "Stage history is incomplete. {omitted} invalid entries omitted." }
            }
            ol {
                for (index, entry) in entries.iter().enumerate() {
                    {
                        let current = entry.exited_at.is_none();
                        let state = if current {
                            if omitted == 0 { "current" } else { "unknown" }
                        } else { "exited" };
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
                                    if omitted == 0 && visit > 1 { span { class: "muted", "Visit {visit}" } }
                                    if current && omitted == 0 {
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
    let trimmed = by.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::actor;

    #[test]
    fn actor_omits_empty_and_whitespace_only_values() {
        assert_eq!(actor(""), None);
        assert_eq!(actor("   "), None);
        assert_eq!(actor("\t\n"), None);
        assert_eq!(actor("\u{2003}"), None);
    }

    #[test]
    fn actor_preserves_readable_name_and_internal_spaces() {
        assert_eq!(actor("Alice"), Some("Alice"));
        assert_eq!(actor("  Alice  "), Some("Alice"));
        assert_eq!(actor(" Alice Smith "), Some("Alice Smith"));
    }
}
