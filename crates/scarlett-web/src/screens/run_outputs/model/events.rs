use std::collections::HashSet;

use super::super::client::StreamItem;
use super::super::stream::{category, event_category, event_name, stage_key, stage_label};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventOrder {
    NewestFirst,
    OldestFirst,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventView {
    pub id: String,
    pub cursor: u64,
    pub recorded_at: u64,
    pub kind: String,
    pub category: &'static str,
    pub event_category: &'static str,
    pub event_name: String,
    pub stage: Option<String>,
    pub stage_key: Option<String>,
    pub detail: String,
}

pub fn view(item: &StreamItem) -> EventView {
    EventView {
        id: item.id.clone(),
        cursor: item.stream_seq,
        recorded_at: item.recorded_at,
        kind: item.kind.clone(),
        category: category(item),
        event_category: event_category(Some(&event_name(item))),
        event_name: event_name(item),
        stage: stage_label(item),
        stage_key: stage_key(item),
        detail: serde_json::to_string_pretty(&item.item).unwrap_or_default(),
    }
}

pub fn filtered(
    items: &[StreamItem],
    search: &str,
    category_filter: Option<&HashSet<String>>,
    stage: Option<&str>,
    order: EventOrder,
) -> Vec<EventView> {
    let needle = search.to_lowercase();
    let mut result: Vec<_> = items
        .iter()
        .filter(|item| {
            let view = view(item);
            category_filter.is_none_or(|categories| {
                categories.contains(view.category) || categories.contains(view.event_category)
            }) && stage.is_none_or(|stage| view.stage.as_deref() == Some(stage))
                && (needle.is_empty()
                    || format!("{} {} {}", view.event_name, view.id, view.detail)
                        .to_lowercase()
                        .contains(&needle))
        })
        .map(view)
        .collect();
    result.sort_by_key(|item| item.cursor);
    result.dedup_by(|next, previous| next.id == previous.id);
    if order == EventOrder::NewestFirst {
        result.reverse();
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaterfallRow {
    pub stage: String,
    pub stage_key: Option<String>,
    pub first_ms: u64,
    pub last_ms: u64,
    pub events: usize,
    pub status: RowStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStatus {
    Running,
    Complete,
    Failed,
}

pub fn waterfall(items: &[StreamItem]) -> Vec<WaterfallRow> {
    let mut rows: Vec<WaterfallRow> = Vec::new();
    for item in items {
        let Some(stage) = stage_label(item) else {
            continue;
        };
        let name = event_name(item);
        let key = stage_key(item);
        let index = match rows
            .iter()
            .position(|row| row.stage == stage && row.stage_key == key)
        {
            Some(index) => index,
            None => {
                rows.push(WaterfallRow {
                    stage: stage.clone(),
                    stage_key: key.clone(),
                    first_ms: item.recorded_at,
                    last_ms: item.recorded_at,
                    events: 0,
                    status: RowStatus::Running,
                });
                rows.len() - 1
            }
        };
        let row = &mut rows[index];
        row.events += 1;
        row.first_ms = row.first_ms.min(item.recorded_at);
        row.last_ms = row.last_ms.max(item.recorded_at);
        if name.ends_with(".failed") || name.ends_with(".errored") {
            row.status = RowStatus::Failed;
        } else if matches!(
            name.as_str(),
            "visit.finished" | "visit.completed" | "stage.finished"
        ) && row.status != RowStatus::Failed
        {
            row.status = RowStatus::Complete;
        }
    }
    rows.sort_by_key(|row| (row.first_ms, row.stage.clone()));
    rows
}

pub fn empty_copy(waterfall_view: bool) -> (&'static str, &'static str) {
    if waterfall_view {
        (
            "No waterfall yet",
            "Waterfall will populate as the run progresses.",
        )
    } else {
        (
            "No events yet",
            "Events will appear here as the run executes.",
        )
    }
}

pub fn no_match_copy() -> &'static str {
    "No events match these filters."
}

pub fn error_copy(waterfall_view: bool, status: Option<u16>) -> (&'static str, String) {
    let title = if waterfall_view {
        "Couldn't load waterfall"
    } else {
        "Couldn't load events"
    };
    let description = match status {
        Some(401 | 403) => "You don't have access to this run's events.".to_owned(),
        Some(404) => "Run events are unavailable.".to_owned(),
        Some(status) => format!("Factory returned HTTP {status}."),
        None => "The event stream could not be reached.".to_owned(),
    };
    (title, description)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(seq: u64, id: &str, event: &str, stage: Option<&str>) -> StreamItem {
        let subject = stage.map(|stage| {
            let (name, visit) = stage.split_once('@').unwrap();
            serde_json::json!({"node":{"name":name,"meta":{}},"visit":visit.parse::<u64>().unwrap(),"firing":2})
        });
        StreamItem {
            run_id: "run".into(),
            stream_seq: seq,
            kind: "workflow".into(),
            id: id.into(),
            recorded_at: seq * 1000,
            item: serde_json::json!({"record":{"body":{"event":event}},"subject":subject,"context":{"execution":1}}),
        }
    }

    #[test]
    fn filters_order_and_deduplicates_the_typed_event_views() {
        let items = vec![
            item(1, "a", "visit.started", Some("build@1")),
            item(2, "b", "visit.finished", Some("build@1")),
            item(2, "b", "visit.finished", Some("build@1")),
            item(3, "c", "run.finished", None),
        ];
        assert_eq!(
            filtered(&items, "", None, None, EventOrder::OldestFirst)
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            filtered(&items, "", None, None, EventOrder::NewestFirst)[0].id,
            "c"
        );
        assert_eq!(
            filtered(
                &items,
                "finished",
                None,
                Some("build@1"),
                EventOrder::OldestFirst
            )
            .len(),
            1
        );
        let workflow = HashSet::from(["Workflow".to_owned()]);
        let lifecycle = HashSet::from(["Lifecycle".to_owned()]);
        let multiple = HashSet::from(["Workflow".to_owned(), "Command".to_owned()]);
        assert_eq!(
            filtered(&items, "", Some(&workflow), None, EventOrder::OldestFirst).len(),
            3
        );
        assert_eq!(
            filtered(&items, "", Some(&lifecycle), None, EventOrder::OldestFirst).len(),
            3
        );
        assert_eq!(
            filtered(&items, "", Some(&multiple), None, EventOrder::OldestFirst).len(),
            3
        );
        assert_eq!(
            filtered(
                &items,
                "",
                Some(&HashSet::new()),
                None,
                EventOrder::OldestFirst
            )
            .len(),
            0
        );
        assert_eq!(view(&items[0]).stage_key.as_deref(), Some("1:2"));
        assert_eq!(view(&items[0]).category, "Workflow");
    }

    #[test]
    fn category_set_combines_transport_and_event_categories() {
        let mut items = vec![item(1, "workflow", "command.started", None)];
        let mut platform = item(2, "platform", "run.lifecycle", None);
        platform.kind = "platform".to_owned();
        items.push(platform);
        let selected = HashSet::from(["Platform".to_owned(), "Agent".to_owned()]);
        assert_eq!(
            filtered(&items, "", Some(&selected), None, EventOrder::OldestFirst)
                .iter()
                .map(|view| view.id.as_str())
                .collect::<Vec<_>>(),
            vec!["platform"]
        );
        let selected = HashSet::from(["Workflow".to_owned(), "Platform".to_owned()]);
        assert_eq!(
            filtered(&items, "", Some(&selected), None, EventOrder::OldestFirst)
                .iter()
                .map(|view| view.id.as_str())
                .collect::<Vec<_>>(),
            vec!["workflow", "platform"]
        );
    }

    #[test]
    fn waterfall_groups_by_stage_and_firing_and_tracks_completion() {
        let items = vec![
            item(1, "a", "visit.started", Some("build@1")),
            item(2, "b", "command.started", Some("build@1")),
            item(3, "c", "visit.finished", Some("build@1")),
            item(4, "d", "visit.started", Some("test@1")),
            item(5, "e", "visit.failed", Some("test@1")),
        ];
        let rows = waterfall(&items);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].stage, "build@1");
        assert_eq!(rows[0].events, 3);
        assert_eq!(rows[0].status, RowStatus::Complete);
        assert_eq!(rows[0].first_ms, 1000);
        assert_eq!(rows[0].last_ms, 3000);
        assert_eq!(rows[1].status, RowStatus::Failed);
    }

    #[test]
    fn empty_and_error_copy_matches_the_contract() {
        assert_eq!(
            empty_copy(false),
            (
                "No events yet",
                "Events will appear here as the run executes."
            )
        );
        assert_eq!(
            empty_copy(true).1,
            "Waterfall will populate as the run progresses."
        );
        assert_eq!(no_match_copy(), "No events match these filters.");
        assert_eq!(error_copy(false, Some(403)).0, "Couldn't load events");
        assert_eq!(error_copy(true, None).0, "Couldn't load waterfall");
        assert!(error_copy(false, Some(403)).1.contains("access"));
        assert_eq!(
            error_copy(false, Some(404)).1,
            "Run events are unavailable."
        );
    }
}
