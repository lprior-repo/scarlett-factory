use serde_json::Value;

use super::api::text;

pub const MAX_FEED_ITEMS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventFeed {
    pub items: Vec<Value>,
    pub cursor: Option<String>,
    pub gap: bool,
    pub listening: bool,
}

impl EventFeed {
    pub fn apply_page(&mut self, page: &Value) {
        if page.get("gap").and_then(Value::as_bool) == Some(true) {
            self.gap = true;
        }
        if let Some(cursor) = page
            .get("cursor")
            .or_else(|| page.get("nextCursor"))
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
        {
            self.cursor = Some(cursor.to_owned());
        }
        let occurrences = page
            .get("events")
            .or_else(|| page.get("occurrences"))
            .or_else(|| page.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.push_all(occurrences);
    }

    pub fn push_all(&mut self, occurrences: Vec<Value>) {
        self.items.extend(occurrences);
        if self.items.len() > MAX_FEED_ITEMS {
            self.gap = true;
            let dropped = self.items.len() - MAX_FEED_ITEMS;
            self.items.drain(..dropped);
        }
    }

    pub fn status(&self) -> &'static str {
        if self.listening {
            "Listening"
        } else if self.gap {
            "Gap"
        } else {
            "Stopped"
        }
    }
}

pub fn task_rows(value: &Value) -> Vec<Value> {
    value
        .get("tasks")
        .or_else(|| value.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub fn next_cursor(value: &Value) -> Option<String> {
    value
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned)
}

pub fn task_input_requests(task: &Value) -> Vec<(String, Value)> {
    task.get("inputRequests")
        .or_else(|| task.get("input_requests"))
        .and_then(Value::as_object)
        .map(|requests| {
            requests
                .iter()
                .map(|(key, request)| (key.clone(), request.clone()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn task_terminal(task: &Value) -> bool {
    matches!(text(task, "status"), "completed" | "failed" | "cancelled")
}

pub fn event_deliveries(event: &Value) -> String {
    let deliveries = event.get("delivery").or_else(|| event.get("deliveries"));
    match deliveries {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::String(value)) => value.clone(),
        _ => String::new(),
    }
}

pub fn apply_stream_frame(feed: &mut EventFeed, frame: &Value) -> Option<String> {
    match text(frame, "type") {
        "active" => {
            feed.listening = true;
            if let Some(cursor) = frame
                .get("cursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
            {
                feed.cursor = Some(cursor.to_owned());
            }
            if frame.get("truncated").and_then(Value::as_bool) == Some(true) {
                feed.gap = true;
            }
            None
        }
        "event" => {
            if let Some(occurrence) = frame.get("occurrence") {
                feed.cursor = occurrence
                    .get("cursor")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| feed.cursor.clone());
                feed.push_all(vec![occurrence.clone()]);
            }
            None
        }
        "heartbeat" => {
            if let Some(cursor) = frame
                .get("cursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
            {
                feed.cursor = Some(cursor.to_owned());
            }
            None
        }
        "error" => Some(text(frame, "message").to_owned()),
        "terminated" => {
            feed.listening = false;
            None
        }
        _ => None,
    }
}

pub const GAP_MESSAGE: &str = "Gap: events may have been skipped";

pub const MAX_PENDING_SSE_BYTES: usize = 64 * 1024;

pub fn sse_data(frame: &str) -> Option<String> {
    if frame.len() > MAX_PENDING_SSE_BYTES {
        return None;
    }
    let data = frame
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    (!data.is_empty()).then_some(data)
}

pub fn take_sse_frame(pending: &mut String) -> Option<String> {
    let lf = pending.find("\n\n");
    let crlf = pending.find("\r\n\r\n");
    let (index, delimiter_len) = match (lf, crlf) {
        (Some(left), Some(right)) if left <= right => (left, 2),
        (Some(_), Some(right)) => (right, 4),
        (Some(left), None) => (left, 2),
        (None, Some(right)) => (right, 4),
        (None, None) => return None,
    };
    let frame = pending[..index].to_owned();
    pending.drain(..index.saturating_add(delimiter_len));
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn feed_is_capped_and_reports_dropped_events_as_a_gap() {
        let mut feed = EventFeed::default();
        feed.push_all((0..205).map(|id| json!({"id": id})).collect());
        assert_eq!(feed.items.len(), MAX_FEED_ITEMS);
        assert_eq!(feed.items[0]["id"], 5);
        assert!(feed.gap);
        feed.apply_page(&json!({"cursor": "next", "events": [{"id": 206}]}));
        assert_eq!(feed.cursor.as_deref(), Some("next"));
        assert_eq!(feed.items.last().unwrap()["id"], 206);
    }

    #[test]
    fn stream_frames_update_the_same_bounded_feed() {
        let mut feed = EventFeed::default();
        assert_eq!(
            apply_stream_frame(
                &mut feed,
                &json!({"type": "active", "cursor": "c1", "truncated": true})
            ),
            None
        );
        assert!(feed.listening && feed.gap);
        apply_stream_frame(
            &mut feed,
            &json!({"type": "event", "occurrence": {"eventId": "e1"}}),
        );
        assert_eq!(feed.items.len(), 1);
        assert_eq!(
            feed.items[0].get("eventId").and_then(Value::as_str),
            Some("e1")
        );
        assert_eq!(
            apply_stream_frame(&mut feed, &json!({"type": "error", "message": "lost"})).as_deref(),
            Some("lost")
        );
        apply_stream_frame(&mut feed, &json!({"type": "terminated"}));
        assert!(!feed.listening);
    }

    #[test]
    fn task_terminal_states_and_cursor_are_explicit() {
        assert!(task_terminal(&json!({"status": "completed"})));
        assert!(!task_terminal(&json!({"status": "input_required"})));
        assert_eq!(next_cursor(&json!({"nextCursor": ""})), None);
        assert_eq!(
            next_cursor(&json!({"nextCursor": "abc"})).as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn frames_without_cursor_keep_the_last_cursor() {
        let mut feed = EventFeed::default();
        apply_stream_frame(&mut feed, &json!({"type": "active", "cursor": "c1"}));
        apply_stream_frame(&mut feed, &json!({"type": "heartbeat"}));
        apply_stream_frame(
            &mut feed,
            &json!({"type": "active", "cursor": "", "truncated": false}),
        );
        assert_eq!(feed.cursor.as_deref(), Some("c1"));
        assert!(!feed.gap);
        feed.apply_page(&json!({"cursor": null, "events": []}));
        assert_eq!(feed.cursor.as_deref(), Some("c1"));
    }

    #[test]
    fn sse_blocks_join_data_lines_and_bound_pending_bytes() {
        let mut pending =
            String::from("data: {\"type\":\r\ndata: \"heartbeat\"}\r\n\r\ndata: [DONE]\n\n");
        assert_eq!(
            sse_data(&take_sse_frame(&mut pending).unwrap()).as_deref(),
            Some("{\"type\":\n\"heartbeat\"}")
        );
        assert_eq!(
            sse_data(&take_sse_frame(&mut pending).unwrap()).as_deref(),
            Some("[DONE]")
        );
        assert_eq!(sse_data(&"x".repeat(MAX_PENDING_SSE_BYTES + 1)), None);
    }
}
