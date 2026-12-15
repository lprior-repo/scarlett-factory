use std::collections::{BTreeMap, BTreeSet};

use dioxus::prelude::*;
use serde::Deserialize;

const MAX_REPORT_BYTES: usize = 512 * 1024;
const MAX_BOARDS: usize = 64;
const MAX_PHASES: usize = 64;

#[derive(Deserialize)]
struct Export {
    report: Report,
    malformed: Vec<String>,
}

#[derive(Deserialize)]
struct Report {
    window: Window,
    boards: Vec<Board>,
    unknown_board_cards: u32,
    unknown_phase_stays: u32,
}

#[derive(Deserialize)]
struct Window {
    since_ms: i64,
    until_ms: i64,
}

#[derive(Deserialize)]
struct Board {
    board: String,
    completed: u32,
    completed_by_kind: BTreeMap<String, u32>,
    flow_time_p50_ms: Option<u64>,
    flow_time_p85_ms: Option<u64>,
    flow_time_count: u32,
    efficiency: Option<f64>,
    phases: Vec<Phase>,
    constraint: Option<String>,
}

#[derive(Deserialize)]
struct Phase {
    key: String,
    kind: Kind,
    load: u32,
    dwell_ms: u64,
    flow_dwell_ms: u64,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Resting,
    Working,
    Terminal,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Resting => "Resting",
            Self::Working => "Working",
            Self::Terminal => "Terminal",
        }
    }
}

fn valid_label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn coherent_board_metrics(board: &Board) -> bool {
    if board.phases.len() > MAX_PHASES || board.completed_by_kind.len() > MAX_PHASES {
        return false;
    }
    let mut kind_total = 0u32;
    for (label, count) in &board.completed_by_kind {
        if !valid_label(label) || *count == 0 {
            return false;
        }
        kind_total = kind_total.saturating_add(*count);
    }
    if kind_total != board.completed || board.flow_time_count > board.completed {
        return false;
    }
    match (
        board.flow_time_count,
        board.flow_time_p50_ms,
        board.flow_time_p85_ms,
    ) {
        (0, None, None) => board.efficiency.is_none(),
        (1.., Some(p50), Some(p85)) => {
            p50 <= p85 && board.efficiency.is_none_or(|e| (0.0..=1.0).contains(&e))
        }
        _ => false,
    }
}

fn read_export(text: &str) -> Result<Export, &'static str> {
    if text.len() > MAX_REPORT_BYTES {
        return Err("Choose a flow report no larger than 512 KB.");
    }
    let export: Export =
        serde_json::from_str(text).map_err(|_| "This file is not a Scarlett flow report.")?;
    let report = &export.report;
    if report.window.since_ms > report.window.until_ms
        || [report.window.since_ms, report.window.until_ms]
            .into_iter()
            .any(|ms| ms.unsigned_abs() > 8_640_000_000_000_000)
        || report.boards.len() > MAX_BOARDS
    {
        return Err("The report window or board count is out of range.");
    }
    let mut boards = BTreeSet::new();
    for board in &report.boards {
        if !valid_label(&board.board)
            || !boards.insert(board.board.as_str())
            || !coherent_board_metrics(board)
        {
            return Err("The report contains invalid board metrics.");
        }
        let mut phases = BTreeSet::new();
        for phase in &board.phases {
            if !valid_label(&phase.key)
                || !phases.insert(phase.key.as_str())
                || phase.flow_dwell_ms > phase.dwell_ms
                || (phase.kind == Kind::Terminal && (phase.load != 0 || phase.dwell_ms != 0))
            {
                return Err("The report contains an invalid, inconsistent, or repeated phase.");
            }
        }
        if board
            .constraint
            .as_deref()
            .is_some_and(|key| !phases.contains(key))
        {
            return Err("The report names a constraint outside its board.");
        }
    }
    Ok(export)
}

fn duration(ms: u64) -> String {
    let minutes = ms / 60_000;
    if minutes >= 1_440 {
        format!("{}d {}h", minutes / 1_440, minutes / 60 % 24)
    } else if minutes >= 60 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else if minutes >= 1 {
        format!("{minutes}m")
    } else {
        format!("{}s", ms / 1_000)
    }
}

fn optional_duration(value: Option<u64>) -> String {
    value.map_or_else(|| "Not measured".into(), duration)
}

fn utc(ms: i64) -> String {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64))
        .to_iso_string()
        .as_string()
        .unwrap_or_default()
}

#[component]
pub(super) fn FlowSnapshot() -> Element {
    let mut export = use_signal(|| None::<Export>);
    let mut error = use_signal(|| None::<&'static str>);
    let mut busy = use_signal(|| false);
    let current = export.read();
    rsx! {
        section { class: "flow-snapshot", aria_labelledby: "flow-snapshot-heading",
            h2 { id: "flow-snapshot-heading", "Flow report" }
            p { class: "muted", "Open a Scarlett flow JSON export. The file stays in this tab; it is not uploaded or associated with this factory." }
            div { class: "flow-snapshot-controls",
                label { r#for: "flow-export", "Flow report JSON" }
                input {
                    id: "flow-export", r#type: "file", accept: ".json,application/json",
                    disabled: busy(),
                    onchange: move |event: FormEvent| async move {
                        if busy() { return; }
                        export.set(None);
                        error.set(None);
                        let Some(file) = event.files().into_iter().next() else { return; };
                        if file.size() > MAX_REPORT_BYTES as u64 {
                            error.set(Some("Choose a flow report no larger than 512 KB."));
                            return;
                        }
                        busy.set(true);
                        match file.read_string().await {
                            Ok(text) => match read_export(&text) {
                                Ok(value) => export.set(Some(value)),
                                Err(message) => error.set(Some(message)),
                            },
                            Err(_) => error.set(Some("Could not read the file.")),
                        }
                        busy.set(false);
                    },
                }
            }
            if busy() { p { role: "status", "Reading report…" } }
            if let Some(message) = error() { p { role: "alert", class: "error", "{message}" } }
            if let Some(value) = current.as_ref() {
                {render_export(value)}
            } else if !busy() && error().is_none() {
                p { class: "muted", "No snapshot loaded. Delivery metrics above are still available." }
            }
        }
    }
}

fn render_export(value: &Export) -> Element {
    let report = &value.report;
    let (since, until) = (utc(report.window.since_ms), utc(report.window.until_ms));
    rsx! {
        p { class: "flow-provenance", "Local snapshot · {since} to {until}" }
        p { class: "muted", "These are board signals, not verified merges or outcomes. The export includes both endpoints; adjacent reports can count a boundary entry twice." }
        if report.unknown_board_cards > 0 || report.unknown_phase_stays > 0 || !value.malformed.is_empty() {
            p { class: "warning", role: "status",
                "Excluded: {report.unknown_board_cards} cards on unknown boards, {report.unknown_phase_stays} unknown phase records, {value.malformed.len()} malformed cards."
            }
        }
        if report.boards.is_empty() {
            p { class: "muted", "This snapshot has no boards." }
        }
        for board in &report.boards {
            {render_board(board)}
        }
    }
}

fn render_board(board: &Board) -> Element {
    let p50 = optional_duration(board.flow_time_p50_ms);
    let p85 = optional_duration(board.flow_time_p85_ms);
    let efficiency = board.efficiency.map_or_else(
        || "Not measured".into(),
        |value| format!("{:.0}% upper bound", value * 100.0),
    );
    let constraint = board.constraint.as_deref().unwrap_or("Not measured");
    rsx! {
        article { key: "{board.board}", class: "flow-board",
            h3 { "{board.board}" }
            dl { class: "metrics-tiles",
                div { dt { "Terminal entries" } dd { "{board.completed}" } }
                div { dt { "Flow time p50" } dd { "{p50}" } }
                div { dt { "Flow time p85" } dd { "{p85}" } }
                div { dt { "Flow efficiency" } dd { "{efficiency}" } }
            }
            p { class: "muted", "{board.flow_time_count} samples, measured from first working phase to the report’s selected terminal phase. Working-stage time is an upper bound, not measured agent-active time." }
            p { strong { "Longest in-flow dwell: " } "{constraint}" }
            table { class: "overview-table",
                caption { "Load and dwell by phase" }
                thead { tr {
                    th { scope: "col", "Phase" }
                    th { scope: "col", "Type" }
                    th { scope: "col", "Open at cutoff" }
                    th { scope: "col", "Dwell" }
                    th { scope: "col", "Dwell during flow" }
                } }
                tbody {
                    for phase in &board.phases {
                        tr { key: "{phase.key}",
                            th { scope: "row", "{phase.key}" }
                            td { {phase.kind.label()} }
                            td { "{phase.load}" }
                            td { {duration(phase.dwell_ms)} }
                            td { {duration(phase.flow_dwell_ms)} }
                        }
                    }
                }
            }
            if !board.completed_by_kind.is_empty() {
                h4 { "Terminal entries by work type" }
                ul {
                    for (label, count) in &board.completed_by_kind {
                        li { key: "{label}", "{label}: {count}" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = include_str!("../fixtures/flow-export.json");

    #[test]
    fn accepts_the_flow_producers_serialized_report() {
        let Ok(data) = read_export(GOOD) else {
            panic!("fixture should match the flow export");
        };
        assert_eq!(data.report.boards.len(), 1);
        assert_eq!(data.report.boards[0].board, "work");
        assert!(!data.report.boards[0].phases.is_empty());
    }

    #[test]
    fn rejects_invalid_input_instead_of_showing_zero() {
        assert!(read_export("{}").is_err());
        assert!(read_export(&" ".repeat(MAX_REPORT_BYTES + 1)).is_err());
        let mut document: serde_json::Value = serde_json::from_str(GOOD).unwrap();
        document["report"]["boards"][0]["efficiency"] = 1.4.into();
        assert!(read_export(&document.to_string()).is_err());
        document["report"]["boards"][0]["efficiency"] = 0.5.into();
        document["report"]["boards"][0]["constraint"] = "other-board".into();
        assert!(read_export(&document.to_string()).is_err());
    }

    #[test]
    fn rejects_impossible_receipt_metrics() -> Result<(), serde_json::Error> {
        for (key, value) in [
            ("flow_time_count", 0.into()),
            ("flow_time_count", 2.into()),
            ("flow_time_p85_ms", serde_json::Value::Null),
            ("completed_by_kind", serde_json::json!({ "feature": 2 })),
        ] {
            let mut doc: serde_json::Value = serde_json::from_str(GOOD)?;
            doc["report"]["boards"][0][key] = value;
            assert!(read_export(&doc.to_string()).is_err(), "{key}");
        }

        let mut doc: serde_json::Value = serde_json::from_str(GOOD)?;
        doc["report"]["boards"][0]["phases"][3]["load"] = 1.into();
        assert!(read_export(&doc.to_string()).is_err());
        Ok(())
    }

    #[test]
    fn accepts_empty_and_missing_measurements_but_not_empty_files() -> Result<(), serde_json::Error>
    {
        let mut doc: serde_json::Value = serde_json::from_str(GOOD)?;
        let board = &mut doc["report"]["boards"][0];
        board["flow_time_count"] = 0.into();
        for key in ["flow_time_p50_ms", "flow_time_p85_ms", "efficiency"] {
            board[key] = serde_json::Value::Null;
        }
        assert!(read_export(&doc.to_string()).is_ok());
        doc["report"]["boards"] = serde_json::json!([]);
        assert!(read_export(&doc.to_string()).is_ok());
        assert!(read_export("").is_err());
        Ok(())
    }
}
