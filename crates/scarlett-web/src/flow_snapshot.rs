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
    if board
        .completed_by_kind
        .keys()
        .any(|label| !valid_label(label))
    {
        return false;
    }
    if super::flow_count::checked_kind_total(board.completed_by_kind.values().copied())
        != Some(board.completed)
        || board.flow_time_count > board.completed
    {
        return false;
    }
    match (
        board.flow_time_count,
        board.flow_time_p50_ms,
        board.flow_time_p85_ms,
    ) {
        (0, None, None) => board.efficiency.is_none(),
        (count @ 1.., Some(p50), Some(p85)) => {
            p50 <= p85
                && (count > 1 || p50 == p85)
                && match board.efficiency {
                    Some(e) => (count > 1 || p85 > 0) && (0.0..=1.0).contains(&e),
                    None => p85 == 0,
                }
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
        let mut has_terminal = false;
        let mut longest: Option<&Phase> = None;
        for phase in &board.phases {
            if !valid_label(&phase.key)
                || !phases.insert(phase.key.as_str())
                || phase.flow_dwell_ms > phase.dwell_ms
                || (phase.kind == Kind::Terminal && (phase.load != 0 || phase.dwell_ms != 0))
            {
                return Err("The report contains an invalid, inconsistent, or repeated phase.");
            }
            match phase.kind {
                Kind::Terminal => has_terminal = true,
                _ if phase.flow_dwell_ms > 0
                    && longest.is_none_or(|best| phase.flow_dwell_ms > best.flow_dwell_ms) =>
                {
                    longest = Some(phase);
                }
                _ => {}
            }
        }
        if board.completed > 0 && !has_terminal {
            return Err("The report counts terminal entries without a terminal phase.");
        }
        if board.constraint.as_deref() != longest.map(|phase| phase.key.as_str()) {
            return Err("The report constraint does not match its longest in-flow dwell.");
        }
    }
    Ok(export)
}

#[derive(Default)]
enum ImportState {
    #[default]
    Empty,
    Reading,
    Loaded(Export),
    Failed(&'static str),
}

enum ImportEvent<'a> {
    Select(Option<u64>),
    Finish(Result<&'a str, ()>),
}

impl ImportState {
    /// Returns true only when the caller should read the accepted file.
    fn apply(&mut self, event: ImportEvent<'_>) -> bool {
        match event {
            ImportEvent::Select(_) if matches!(self, Self::Reading) => false,
            ImportEvent::Select(None) => {
                *self = Self::Empty;
                false
            }
            ImportEvent::Select(Some(bytes)) if bytes > MAX_REPORT_BYTES as u64 => {
                *self = Self::Failed("Choose a flow report no larger than 512 KB.");
                false
            }
            ImportEvent::Select(Some(_)) => {
                *self = Self::Reading;
                true
            }
            ImportEvent::Finish(result) if matches!(self, Self::Reading) => {
                *self = match result {
                    Ok(text) => match read_export(text) {
                        Ok(export) => Self::Loaded(export),
                        Err(message) => Self::Failed(message),
                    },
                    Err(()) => Self::Failed("Could not read the file."),
                };
                false
            }
            ImportEvent::Finish(_) => false,
        }
    }
}

fn duration(ms: u64) -> String {
    let minutes = ms / 60_000;
    if minutes >= 1_440 {
        format!("{}d {}h", minutes / 1_440, minutes / 60 % 24)
    } else if minutes >= 60 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else if minutes >= 1 {
        format!("{minutes}m")
    } else if (1..1_000).contains(&ms) {
        format!("{ms}ms")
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
    let mut state = use_signal(ImportState::default);
    let current = state.read();
    rsx! {
        section { class: "flow-snapshot", aria_labelledby: "flow-snapshot-heading",
            h2 { id: "flow-snapshot-heading", "Flow report" }
            p { id: "flow-export-help", class: "muted", "Open a Scarlett flow JSON export. The file stays in this tab; it is not uploaded or associated with this factory." }
            div { class: "flow-snapshot-controls",
                label { r#for: "flow-export", "Flow report JSON" }
                input {
                    id: "flow-export", r#type: "file", accept: ".json,application/json",
                    aria_describedby: if matches!(&*current, ImportState::Failed(_)) { "flow-export-help flow-export-error" } else { "flow-export-help" },
                    "aria-invalid": if matches!(&*current, ImportState::Failed(_)) { "true" } else { "false" },
                    disabled: matches!(&*current, ImportState::Reading),
                    onchange: move |event: FormEvent| async move {
                        let file = event.files().into_iter().next();
                        let read = state.write().apply(ImportEvent::Select(file.as_ref().map(|file| file.size())));
                        if let (true, Some(file)) = (read, file) {
                            let text = file.read_string().await;
                            state.write().apply(ImportEvent::Finish(text.as_deref().map_err(|_| ())));
                        }
                    },
                }
            }
            match &*current {
                ImportState::Reading => rsx! { p { role: "status", "Reading report…" } },
                ImportState::Failed(message) => rsx! { p { id: "flow-export-error", role: "alert", class: "error", "{message}" } },
                ImportState::Loaded(value) => render_export(value),
                ImportState::Empty => rsx! { p { class: "muted", "No snapshot loaded. Delivery metrics above are still available." } },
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
        |value| {
            format!(
                "{} upper bound",
                scarlett_core::flow::efficiency_upper_bound_percent(value)
            )
        },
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

    

    

    #[test]
    fn nonzero_subseconds_are_not_displayed_as_zero() {
        assert_eq!(duration(0), "0s");
        assert_eq!(duration(1), "1ms");
        assert_eq!(duration(999), "999ms");
        assert_eq!(duration(1_000), "1s");
        assert_eq!(duration(60_000), "1m");
        assert_eq!(duration(3_660_000), "1h 1m");
        assert_eq!(duration(90_000_000), "1d 1h");
    }

    

    

    

    

    

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Step {
        Clear,
        Select,
        Oversize,
        Success,
        Alternate,
        Invalid,
        ReadError,
        OversizeDecoded,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Seen {
        Empty,
        Reading,
        Work,
        Other,
        Malformed,
        Oversize,
        ReadError,
    }

    fn expected(seen: Seen, step: Step) -> (bool, Seen) {
        use Seen as S;
        use Step as E;
        match (seen, step) {
            (S::Reading, E::Success) => (false, S::Work),
            (S::Reading, E::Alternate) => (false, S::Other),
            (S::Reading, E::Invalid) => (false, S::Malformed),
            (S::Reading, E::ReadError) => (false, S::ReadError),
            (S::Reading, E::OversizeDecoded) => (false, S::Oversize),
            (S::Reading, _) => (false, S::Reading),
            (_, E::Clear) => (false, S::Empty),
            (_, E::Select) => (true, S::Reading),
            (_, E::Oversize) => (false, S::Oversize),
            _ => (false, seen),
        }
    }

    

    

    
}
