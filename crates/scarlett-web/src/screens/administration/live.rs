use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_EVENTS: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunStreamItem {
    pub run_id: String,
    pub stream_seq: u64,
    pub kind: String,
    pub id: String,
    pub recorded_at: u64,
    pub item: Value,
}

impl RunStreamItem {
    pub fn from_payload(payload: &Value) -> Option<Self> {
        let item = serde_json::from_value(payload.clone()).ok()?;
        let item: Self = item;
        (item.kind == "workflow" || item.kind == "platform").then_some(item)
    }

    pub fn key(&self) -> String {
        format!("{}:stream:{}", self.run_id, self.stream_seq)
    }

    pub fn event_name(&self) -> &str {
        if self.kind == "platform" {
            return self
                .item
                .pointer("/record/kind")
                .and_then(Value::as_str)
                .unwrap_or(&self.kind);
        }
        self.item
            .pointer("/record/body/event")
            .or_else(|| self.item.pointer("/derived/event"))
            .and_then(Value::as_str)
            .unwrap_or(&self.kind)
    }

    pub fn category(&self) -> DebugCategory {
        if self.kind == "platform" {
            return DebugCategory::Platform;
        }
        let name = self.event_name();
        let prefix = name.split('.').next().unwrap_or(name);
        match prefix {
            "agent" => DebugCategory::Agent,
            "command" => DebugCategory::Command,
            "run" | "stage" | "parallel" | "subgraph" | "edge" | "loop" | "prompt" => {
                DebugCategory::Lifecycle
            }
            "interview" => DebugCategory::Human,
            _ => DebugCategory::System,
        }
    }

    pub fn provenance(&self) -> DebugCategory {
        if self.kind == "platform" {
            DebugCategory::Platform
        } else {
            DebugCategory::Workflow
        }
    }

    pub fn matches_category(&self, category: DebugCategory) -> bool {
        self.category() == category || self.provenance() == category
    }

    pub fn search_text(&self) -> String {
        let body = if self.kind == "platform" {
            self.item.pointer("/record").cloned().unwrap_or(Value::Null)
        } else {
            let mut body = self
                .item
                .pointer("/record/body")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default()));
            if let Some(object) = body.as_object_mut() {
                object.insert(
                    "derived".into(),
                    self.item
                        .pointer("/derived")
                        .cloned()
                        .unwrap_or(Value::Null),
                );
            }
            body
        };
        format!("{} {}", self.event_name(), body).to_lowercase()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugCategory {
    Agent,
    Command,
    Lifecycle,
    Human,
    System,
    Workflow,
    Platform,
}

impl DebugCategory {
    pub const ALL: [Self; 7] = [
        Self::Agent,
        Self::Command,
        Self::Lifecycle,
        Self::Human,
        Self::System,
        Self::Workflow,
        Self::Platform,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Command => "Command",
            Self::Lifecycle => "Lifecycle",
            Self::Human => "Human",
            Self::System => "System",
            Self::Workflow => "Workflow",
            Self::Platform => "Platform",
        }
    }
}

pub fn append_live_event(buffer: &mut VecDeque<RunStreamItem>, item: RunStreamItem) -> bool {
    let key = item.key();
    if buffer.iter().any(|existing| existing.key() == key) {
        return false;
    }
    buffer.push_front(item);
    let dropped = buffer.len() > MAX_EVENTS;
    buffer.truncate(MAX_EVENTS);
    dropped
}

pub fn filter_events<'a>(
    events: impl IntoIterator<Item = &'a RunStreamItem>,
    categories: &[DebugCategory],
    search: &str,
) -> Vec<&'a RunStreamItem> {
    let search = search.to_lowercase();
    events
        .into_iter()
        .filter(|item| {
            categories.is_empty()
                || categories
                    .iter()
                    .any(|category| item.matches_category(*category))
        })
        .filter(|item| {
            search.is_empty()
                || format!("{} {}", item.search_text(), item.run_id.to_lowercase())
                    .contains(&search)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(run: &str, seq: u64) -> RunStreamItem {
        RunStreamItem {
            run_id: run.into(),
            stream_seq: seq,
            kind: "workflow".into(),
            id: format!("coordinator/{seq}/0"),
            recorded_at: seq * 1000,
            item: json!({"record": {"body": {"event": "run.finished", "value": "done"}}}),
        }
    }

    #[test]
    fn payload_validation_drops_non_stream_frames() {
        assert!(RunStreamItem::from_payload(&json!({"stream_seq": 1, "kind": "other"})).is_none());
        assert!(RunStreamItem::from_payload(&json!("not json")).is_none());
        let valid = serde_json::to_value(item("run", 1)).unwrap();
        assert_eq!(
            RunStreamItem::from_payload(&valid).unwrap().event_name(),
            "run.finished"
        );
    }

    #[test]
    fn buffer_prepends_dedupes_and_caps_at_one_thousand() {
        let mut events = VecDeque::new();
        assert!(!append_live_event(&mut events, item("a", 1)));
        assert!(!append_live_event(&mut events, item("a", 1)));
        assert_eq!(events.len(), 1);
        for seq in 0..MAX_EVENTS as u64 {
            append_live_event(&mut events, item("b", seq));
        }
        assert_eq!(events.len(), MAX_EVENTS);
        assert!(append_live_event(&mut events, item("c", 1)));
        assert_eq!(events.len(), MAX_EVENTS);
        assert_eq!(events.front().unwrap().run_id, "c");
        assert!(!events.iter().any(|event| event.run_id == "a"));
    }

    #[test]
    fn same_sequence_on_different_runs_is_not_a_duplicate() {
        let mut events = VecDeque::new();
        append_live_event(&mut events, item("a", 1));
        append_live_event(&mut events, item("b", 1));
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn filters_match_category_search_and_run_id() {
        let events = vec![item("Run-A", 1), item("run-b", 2)];
        assert_eq!(
            filter_events(&events, &[DebugCategory::Lifecycle], "").len(),
            2
        );
        assert!(filter_events(&events, &[DebugCategory::Human], "").is_empty());
        assert_eq!(filter_events(&events, &[], "run-a").len(), 1);
        assert_eq!(filter_events(&events, &[], "done").len(), 2);
        assert!(filter_events(&events, &[], "zzz-no-match").is_empty());
    }

    #[test]
    fn platform_kind_and_event_prefixes_match_upstream() {
        let mut platform = item("run", 1);
        platform.kind = "platform".into();
        platform.item = json!({"record": {"kind": "run.notice"}});
        assert_eq!(platform.event_name(), "run.notice");
        assert_eq!(platform.category(), DebugCategory::Platform);
        assert!(platform.matches_category(DebugCategory::Platform));
        assert!(!platform.matches_category(DebugCategory::Lifecycle));
        assert!(item("run", 2).matches_category(DebugCategory::Workflow));
        assert!(item("run", 2).matches_category(DebugCategory::Lifecycle));
        assert_eq!(DebugCategory::ALL.len(), 7);
        assert_eq!(DebugCategory::Lifecycle.label(), "Lifecycle");
    }
}
