use std::collections::{HashMap, HashSet};

use super::client::{ApiError, ProjectRun, StreamItem};

pub const MAX_EVENTS: usize = 5_000;
pub const MAX_PAGES: usize = 50;
pub const MAX_PENDING_BYTES: usize = 1_048_576;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamStatus {
    Loading,
    Live,
    Reconnecting,
    Stale,
}

impl StreamStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loading => "Loading",
            Self::Live => "Live",
            Self::Reconnecting => "Reconnecting",
            Self::Stale => "Stale",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Append {
    Added(usize),
    Duplicate,
    Gap,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventBuffer {
    items: Vec<StreamItem>,
    ids: HashSet<String>,
    cursor: u64,
}

impl EventBuffer {
    pub fn items(&self) -> &[StreamItem] {
        &self.items
    }

    pub fn cursor(&self) -> u64 {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.ids.clear();
        self.cursor = 0;
    }

    pub fn append(&mut self, item: StreamItem) -> Append {
        if self.ids.contains(&item.id) {
            return Append::Duplicate;
        }
        if item.stream_seq <= self.cursor {
            return Append::Duplicate;
        }
        if self.cursor != 0 && item.stream_seq != self.cursor + 1 {
            return Append::Gap;
        }
        self.ids.insert(item.id.clone());
        self.cursor = item.stream_seq;
        self.items.push(item);
        if self.items.len() > MAX_EVENTS {
            let removed = self
                .items
                .drain(..self.items.len() - MAX_EVENTS)
                .collect::<Vec<_>>();
            for item in removed {
                self.ids.remove(&item.id);
            }
        }
        Append::Added(self.items.len())
    }

    pub fn replace(&mut self, items: Vec<StreamItem>) {
        self.clear();
        for item in items {
            let _ = self.append(item);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Resume(u64),
    ResetAndReplay,
}

pub fn recovery(buffer: &mut EventBuffer, error: &ApiError) -> Recovery {
    if error.message.contains("sequence gap") {
        buffer.clear();
        Recovery::ResetAndReplay
    } else {
        Recovery::Resume(buffer.cursor())
    }
}

pub async fn replay(run: &ProjectRun, buffer: &mut EventBuffer) -> Result<usize, ApiError> {
    let mut added = 0;
    for _ in 0..MAX_PAGES {
        let page = run.events(buffer.cursor()).await?;
        let has_more = page.meta.has_more;
        let count = page.data.len();
        for item in page.data {
            match buffer.append(item) {
                Append::Added(_) => added += 1,
                Append::Duplicate => {}
                Append::Gap => {
                    return Err(ApiError::transport(
                        "Event stream has a sequence gap; retry to reload the snapshot.",
                    ));
                }
            }
        }
        if !has_more || count == 0 {
            return Ok(added);
        }
    }
    Err(ApiError::transport(
        "Event stream exceeded the replay page limit; retry to reload.",
    ))
}

pub fn validate_frame(value: &serde_json::Value) -> bool {
    value
        .get("stream_seq")
        .and_then(serde_json::Value::as_u64)
        .is_some()
        && value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .is_some()
        && matches!(
            value.get("kind").and_then(serde_json::Value::as_str),
            Some("workflow" | "platform")
        )
}

pub fn parse_frame(frame: &str) -> Result<Vec<StreamItem>, ApiError> {
    let mut items = Vec::new();
    let mut data = String::new();
    for line in frame.lines() {
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim_start());
        }
    }
    if data.is_empty() {
        return Ok(items);
    }
    let value: serde_json::Value =
        serde_json::from_str(&data).map_err(|error| ApiError::transport(error.to_string()))?;
    if validate_frame(&value) {
        items.push(
            serde_json::from_value(value)
                .map_err(|error| ApiError::transport(error.to_string()))?,
        );
    }
    Ok(items)
}

pub fn split_frames(pending: &mut String) -> Result<Vec<String>, ApiError> {
    let mut frames = Vec::new();
    loop {
        let bytes = pending.as_bytes();
        let mut cursor = 0;
        let mut delimiter = None;
        while cursor < bytes.len() {
            if bytes[cursor] == b'\n' {
                if bytes.get(cursor + 1) == Some(&b'\n') {
                    delimiter = Some((cursor, cursor + 2));
                    break;
                }
                if bytes.get(cursor + 1) == Some(&b'\r') && bytes.get(cursor + 2) == Some(&b'\n') {
                    delimiter = Some((cursor, cursor + 3));
                    break;
                }
            }
            cursor += 1;
        }
        let Some((end, next)) = delimiter else {
            break;
        };
        frames.push(pending[..end].replace("\r\n", "\n"));
        pending.drain(..next);
        if pending.len() > MAX_PENDING_BYTES {
            return Err(ApiError::transport(
                "Event stream frame exceeded the pending buffer limit.",
            ));
        }
    }
    if pending.len() > MAX_PENDING_BYTES {
        return Err(ApiError::transport(
            "Event stream frame exceeded the pending buffer limit.",
        ));
    }
    Ok(frames)
}

#[cfg(target_arch = "wasm32")]
pub async fn attach(
    run: &ProjectRun,
    after: u64,
    mut on_item: impl FnMut(StreamItem) -> Append,
) -> Result<(), ApiError> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{ReadableStreamDefaultReader, ReadableStreamReadResult};

    let window =
        web_sys::window().ok_or_else(|| ApiError::transport("Browser window is unavailable."))?;
    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    let headers = web_sys::Headers::new().map_err(js_error)?;
    headers
        .set("accept", "text/event-stream")
        .map_err(js_error)?;
    headers
        .set("X-Scarlett-Project", run.api().project_id())
        .map_err(js_error)?;
    init.set_headers(headers.as_ref());
    let request =
        web_sys::Request::new_with_str_and_init(&run.attach_url(after), &init).map_err(js_error)?;
    let value = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(js_error)?;
    let response: web_sys::Response = value.dyn_into().map_err(js_error)?;
    if !response.ok() {
        let status = response.status();
        let body = JsFuture::from(response.text().map_err(js_error)?)
            .await
            .map_err(js_error)?;
        return Err(ApiError {
            status: Some(status),
            message: body
                .as_string()
                .unwrap_or_else(|| format!("Factory returned HTTP {status}")),
            request_id: None,
        });
    }
    let stream = response
        .body()
        .ok_or_else(|| ApiError::transport("Event stream has no response body."))?;
    let reader: ReadableStreamDefaultReader = stream.get_reader().unchecked_into();
    let decoder = web_sys::TextDecoder::new().map_err(js_error)?;
    let mut pending = String::new();
    loop {
        let result = JsFuture::from(reader.read()).await.map_err(js_error)?;
        let result: ReadableStreamReadResult = result.unchecked_into();
        if result.get_done().unwrap_or(false) {
            break;
        }
        let value = result.get_value();
        let bytes = js_sys::Uint8Array::new(&value).to_vec();
        let options = web_sys::TextDecodeOptions::new();
        options.set_stream(true);
        let decoded = decoder
            .decode_with_u8_array_and_options(&bytes, &options)
            .map_err(js_error)?;
        if pending.len().saturating_add(decoded.len()) > MAX_PENDING_BYTES {
            reader.release_lock();
            return Err(ApiError::transport(
                "Event stream frame exceeded the pending buffer limit.",
            ));
        }
        pending.push_str(&decoded);
        for frame in split_frames(&mut pending)? {
            for item in parse_frame(&frame)? {
                if on_item(item) == Append::Gap {
                    reader.release_lock();
                    return Err(ApiError::transport(
                        "Event stream has a sequence gap; reload the snapshot.",
                    ));
                }
            }
        }
    }
    reader.release_lock();
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn attach(
    _run: &ProjectRun,
    _after: u64,
    _on_item: impl FnMut(StreamItem) -> Append,
) -> Result<(), ApiError> {
    Err(ApiError::transport(
        "Live event attachment is available in the browser build.",
    ))
}

#[cfg(target_arch = "wasm32")]
fn js_error(error: wasm_bindgen::JsValue) -> ApiError {
    ApiError::transport(error.as_string().unwrap_or_else(|| format!("{error:?}")))
}

pub fn event_name(item: &StreamItem) -> String {
    if item.kind == "workflow" {
        nested_string(&item.item, &["record", "body", "event"])
            .or_else(|| nested_string(&item.item, &["derived", "event"]))
            .unwrap_or_else(|| item.kind.clone())
    } else {
        nested_string(&item.item, &["record", "kind"]).unwrap_or_else(|| item.kind.clone())
    }
}

pub fn stage_label(item: &StreamItem) -> Option<String> {
    if item.kind != "workflow" {
        return None;
    }
    let node = nested(&item.item, &["subject", "node"])?;
    let meta = node.get("meta");
    if meta
        .and_then(|meta| meta.get("synthetic"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
        || meta
            .and_then(|meta| meta.get("kind"))
            .and_then(serde_json::Value::as_str)
            == Some("parallel.branch")
    {
        return None;
    }
    let name = node.get("name")?.as_str()?;
    let visit = nested(&item.item, &["subject", "visit"])
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    Some(format!("{name}@{visit}"))
}

pub fn stage_key(item: &StreamItem) -> Option<String> {
    if item.kind != "workflow" {
        return None;
    }
    let firing = nested(&item.item, &["subject", "firing"])?.as_u64()?;
    let execution = nested(&item.item, &["context", "execution"])?.as_u64()?;
    Some(format!("{execution}:{firing}"))
}

pub fn category(item: &StreamItem) -> &'static str {
    if item.kind == "platform" {
        "Platform"
    } else {
        "Workflow"
    }
}

pub fn event_category(name: Option<&str>) -> &'static str {
    match name
        .and_then(|name| name.split('.').next())
        .unwrap_or_default()
    {
        "agent" => "Agent",
        "command" => "Command",
        "run" | "stage" | "parallel" | "subgraph" | "edge" | "loop" | "prompt" | "visit" => {
            "Lifecycle"
        }
        "interview" => "Human",
        _ => "System",
    }
}

pub fn search_text(item: &StreamItem) -> String {
    format!(
        "{} {} {} {}",
        event_name(item),
        item.id,
        stage_label(item).unwrap_or_default(),
        item.item
    )
    .to_lowercase()
}

pub fn filter_items<'a>(
    items: &'a [StreamItem],
    categories: &HashSet<String>,
    search: &str,
) -> Vec<&'a StreamItem> {
    let needle = search.to_lowercase();
    items
        .iter()
        .filter(|item| {
            (categories.is_empty() || categories.contains(category(item)))
                && (needle.is_empty() || search_text(item).contains(&needle))
        })
        .collect()
}

pub fn category_summary(selected: Option<&HashSet<String>>, available: &HashSet<String>) -> String {
    match selected {
        None => "All types".to_owned(),
        Some(selected) if selected.len() == available.len() => "All types".to_owned(),
        Some(selected) if selected.is_empty() => "No types".to_owned(),
        Some(selected) if selected.len() <= 2 => {
            let mut labels = selected.iter().cloned().collect::<Vec<_>>();
            labels.sort();
            labels.join(", ")
        }
        Some(selected) => format!("{} types", selected.len()),
    }
}

fn nested<'a>(value: &'a serde_json::Value, path: &[&str]) -> Option<&'a serde_json::Value> {
    path.iter().try_fold(value, |value, key| value.get(*key))
}

fn nested_string(value: &serde_json::Value, path: &[&str]) -> Option<String> {
    nested(value, path)?.as_str().map(str::to_owned)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phase {
    pub label: &'static str,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

pub fn phases(items: &[StreamItem], created_ms: i64) -> Vec<Phase> {
    if created_ms <= 0 {
        return Vec::new();
    }
    let mut transitions: HashMap<String, i64> = HashMap::new();
    for item in items {
        if item.kind != "platform"
            || nested_string(&item.item, &["record", "kind"]).as_deref() != Some("run.lifecycle")
        {
            continue;
        }
        if let Some(transition) = nested_string(&item.item, &["record", "transition"]) {
            transitions
                .entry(transition)
                .or_insert(item.recorded_at as i64);
        }
    }
    let at = |key: &str| transitions.get(key).copied();
    let terminal = at("succeeded")
        .or_else(|| at("failed"))
        .or_else(|| at("dead"));
    let mut result = vec![Phase {
        label: "Submitted",
        start_ms: created_ms,
        end_ms: at("start_requested")
            .or_else(|| at("pending"))
            .or_else(|| at("runnable"))
            .or_else(|| at("starting"))
            .or_else(|| at("running"))
            .or(terminal),
    }];
    for (key, label, next) in [
        (
            "pending",
            "Pending",
            &["runnable", "starting", "running"][..],
        ),
        ("runnable", "Runnable", &["starting", "running"][..]),
        ("starting", "Initializing", &["running"][..]),
        ("running", "Running", &[][..]),
    ] {
        if let Some(start_ms) = at(key) {
            let end_ms = next.iter().find_map(|key| at(key)).or(terminal);
            result.push(Phase {
                label,
                start_ms,
                end_ms,
            });
        }
    }
    result
}

pub fn format_duration(ms: i64) -> String {
    if ms < 1_000 {
        format!("{}ms", ms.max(0))
    } else if ms < 60_000 {
        let seconds = ms as f64 / 1_000.0;
        if ms % 1_000 == 0 {
            format!("{}s", seconds as i64)
        } else {
            format!("{seconds:.1}s")
        }
    } else if ms < 3_600_000 {
        let minutes = ms / 60_000;
        let seconds = (ms % 60_000 + 500) / 1_000;
        if seconds > 0 {
            format!("{minutes}m {seconds}s")
        } else {
            format!("{minutes}m")
        }
    } else if ms < 86_400_000 {
        let hours = ms / 3_600_000;
        let minutes = (ms % 3_600_000 + 30_000) / 60_000;
        if minutes > 0 {
            format!("{hours}h {minutes}m")
        } else {
            format!("{hours}h")
        }
    } else {
        let days = ms / 86_400_000;
        let hours = (ms % 86_400_000 + 1_800_000) / 3_600_000;
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(seq: u64, id: &str, kind: &str, value: serde_json::Value) -> StreamItem {
        StreamItem {
            run_id: "run".to_owned(),
            stream_seq: seq,
            kind: kind.to_owned(),
            id: id.to_owned(),
            recorded_at: seq * 1_000,
            item: value,
        }
    }

    #[test]
    fn gap_recovery_resets_cursor_instead_of_repeating_the_failed_attachment() {
        let error = ApiError::transport("Event stream has a sequence gap; reload the snapshot.");
        let mut buffer = EventBuffer::default();
        assert!(matches!(
            buffer.append(item(8, "old", "workflow", serde_json::json!({}))),
            Append::Added(_)
        ));
        buffer.clear();
        buffer.append(item(1, "old", "workflow", serde_json::json!({})));
        for sequence in 2..=8 {
            let id = format!("old-{sequence}");
            assert!(matches!(
                buffer.append(item(sequence, &id, "workflow", serde_json::json!({}))),
                Append::Added(_)
            ));
        }
        assert_eq!(recovery(&mut buffer, &error), Recovery::ResetAndReplay);
        assert_eq!(buffer.cursor(), 0);
        assert!(buffer.items().is_empty());
        assert!(matches!(
            buffer.append(item(2, "new", "workflow", serde_json::json!({}))),
            Append::Added(_)
        ));
        assert_eq!(buffer.cursor(), 2);
        buffer.clear();
        buffer.append(item(1, "new", "workflow", serde_json::json!({})));
        assert_eq!(
            recovery(&mut buffer, &ApiError::transport("offline")),
            Recovery::Resume(1)
        );
        assert_eq!(buffer.cursor(), 1);
    }

    #[test]
    fn buffer_deduplicates_and_detects_gaps() {
        let mut buffer = EventBuffer::default();
        assert_eq!(
            buffer.append(item(1, "a", "workflow", serde_json::json!({}))),
            Append::Added(1)
        );
        assert_eq!(
            buffer.append(item(1, "a", "workflow", serde_json::json!({}))),
            Append::Duplicate
        );
        assert_eq!(
            buffer.append(item(3, "c", "workflow", serde_json::json!({}))),
            Append::Gap
        );
        assert_eq!(buffer.cursor(), 1);
        assert_eq!(
            buffer.append(item(2, "b", "workflow", serde_json::json!({}))),
            Append::Added(2)
        );
    }

    #[test]
    fn event_mapping_uses_workflow_body_platform_kind_and_stage_visit() {
        let workflow = item(
            1,
            "a",
            "workflow",
            serde_json::json!({
                "record":{"body":{"event":"visit.started"}},
                "subject":{"visit":2,"node":{"name":"build","meta":{}}}
            }),
        );
        assert_eq!(event_name(&workflow), "visit.started");
        assert_eq!(stage_label(&workflow).as_deref(), Some("build@2"));
        assert_eq!(category(&workflow), "Workflow");
        assert_eq!(event_category(Some("visit.started")), "Lifecycle");
        assert_eq!(event_category(Some("agent.started")), "Agent");
        let platform = item(
            2,
            "b",
            "platform",
            serde_json::json!({"record":{"kind":"run.lifecycle","transition":"running"}}),
        );
        assert_eq!(event_name(&platform), "run.lifecycle");
        assert_eq!(category(&platform), "Platform");
        assert_eq!(event_category(Some("agent.started")), "Agent");
        assert!(search_text(&platform).contains("running"));
        let keyed = item(
            3,
            "c",
            "workflow",
            serde_json::json!({
                "record":{"body":{"event":"visit.started"}},
                "subject":{"visit":2,"firing":7,"node":{"name":"build","meta":{}}},
                "context":{"execution":3}
            }),
        );
        assert_eq!(stage_key(&keyed).as_deref(), Some("3:7"));
        assert_eq!(stage_key(&workflow), None);
        assert_eq!(stage_key(&platform), None);
    }

    #[test]
    fn parses_multiline_sse_and_preserves_partial_frames() {
        let mut pending = "data: {\"stream_seq\":1,".to_owned();
        assert!(split_frames(&mut pending).unwrap().is_empty());
        pending.push_str("\"kind\":\"workflow\",\"id\":\"a\"}\n\ndata: ignored\n\nrest");
        let frames = split_frames(&mut pending).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(pending, "rest");
        assert_eq!(parse_frame(&frames[0]).unwrap().len(), 1);
        assert!(parse_frame(&frames[1]).is_err());
    }

    #[test]
    fn filters_and_phase_derivation_match_stream_records() {
        let items = vec![
            item(
                1,
                "a",
                "platform",
                serde_json::json!({"record":{"kind":"run.lifecycle","transition":"pending"}}),
            ),
            item(
                2,
                "b",
                "platform",
                serde_json::json!({"record":{"kind":"run.lifecycle","transition":"running"}}),
            ),
        ];
        let phases = phases(&items, 500);
        assert_eq!(
            phases.iter().map(|phase| phase.label).collect::<Vec<_>>(),
            vec!["Submitted", "Pending", "Running"]
        );
        assert_eq!(phases[0].start_ms, 500);
        assert_eq!(phases[0].end_ms, Some(1_000));
        assert_eq!(phases[1].start_ms, 1_000);
        assert_eq!(phases[1].end_ms, Some(2_000));
        assert_eq!(phases[2].start_ms, 2_000);
        assert_eq!(phases[2].end_ms, None);
        assert_eq!(format_duration(1_500), "1.5s");
        assert_eq!(format_duration(61_000), "1m 1s");
        let selected = HashSet::from(["Platform".to_owned()]);
        assert_eq!(filter_items(&items, &selected, "running").len(), 1);
        assert_eq!(category_summary(None, &selected), "All types");
        assert_eq!(
            category_summary(Some(&HashSet::new()), &selected),
            "No types"
        );
        assert_eq!(category_summary(Some(&selected), &selected), "All types");
    }
}
