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
    runs: Runs,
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
struct Runs {
    started: u32,
    complete: u32,
    error: u32,
    interrupted: u32,
    unknown: u32,
    running: u32,
    success_rate: Option<f64>,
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
    efficiency_count: u32,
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
    cycle: Option<StationCycle>,
}

#[derive(Deserialize)]
struct StationCycle {
    median_ms: u64,
    samples: usize,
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

fn coherent_runs(runs: &Runs) -> bool {
    let finished = [runs.complete, runs.error, runs.interrupted, runs.unknown]
        .into_iter()
        .try_fold(0u32, u32::checked_add);
    finished.is_some_and(|finished| {
        finished.checked_add(runs.running) == Some(runs.started)
            && match runs.success_rate {
                Some(rate) => {
                    finished > 0
                        && (0.0..=1.0).contains(&rate)
                        && ((rate == 0.0) == (runs.complete == 0))
                        && ((rate == 1.0) == (runs.complete == finished))
                        && (rate - f64::from(runs.complete) / f64::from(finished)).abs() < 1e-9
                }
                None => finished == 0,
            }
    })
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
        || board.efficiency_count > board.flow_time_count
        || match board.efficiency {
            Some(e) => board.efficiency_count == 0 || !(0.0..=1.0).contains(&e),
            None => board.efficiency_count != 0,
        }
    {
        return false;
    }
    match (
        board.flow_time_count,
        board.flow_time_p50_ms,
        board.flow_time_p85_ms,
    ) {
        (0, None, None) => true,
        (count @ 1.., Some(p50), Some(p85)) => p50 <= p85 && (count > 1 || p50 == p85),
        _ => false,
    }
}

fn read_export(text: &str) -> Result<Export, &'static str> {
    if text.len() > MAX_REPORT_BYTES {
        return Err("Choose a flow report no larger than 512 KB.");
    }
    let export: Export =
        serde_json::from_str(text).map_err(|_| "This file is not a current Scarlett flow report. Export it again if it came from an older version.")?;
    let report = &export.report;
    if report.window.since_ms > report.window.until_ms
        || [report.window.since_ms, report.window.until_ms]
            .into_iter()
            .any(|ms| ms.unsigned_abs() > 8_640_000_000_000_000)
        || report.boards.len() > MAX_BOARDS
    {
        return Err("The report window or board count is out of range.");
    }
    if !coherent_runs(&report.runs) {
        return Err("The report contains inconsistent run counts.");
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
                || phase.cycle.as_ref().is_some_and(|cycle| phase.kind != Kind::Working || cycle.samples == 0)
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

fn exclusion_summary(
    unknown_board_cards: u32,
    unknown_phase_stays: u32,
    malformed_cards: usize,
) -> String {
    let board_cards = if unknown_board_cards == 1 {
        "card"
    } else {
        "cards"
    };
    let phase_records = if unknown_phase_stays == 1 {
        "record"
    } else {
        "records"
    };
    let malformed = if malformed_cards == 1 {
        "card"
    } else {
        "cards"
    };
    format!(
        "Excluded: {unknown_board_cards} {board_cards} on unknown boards, {unknown_phase_stays} unknown phase {phase_records}, {malformed_cards} malformed {malformed}."
    )
}

fn sample_label(count: u32) -> String {
    let noun = if count == 1 { "sample" } else { "samples" };
    format!("{count} {noun}")
}

fn render_export(value: &Export) -> Element {
    let report = &value.report;
    let (since, until) = (utc(report.window.since_ms), utc(report.window.until_ms));
    rsx! {
        p { class: "flow-provenance", "Local snapshot · {since} to {until}" }
        p { class: "muted", "These are board signals, not verified merges or outcomes. The export includes both endpoints; adjacent reports can count a boundary entry twice." }
        if report.unknown_board_cards > 0 || report.unknown_phase_stays > 0 || !value.malformed.is_empty() {
            p { class: "warning", role: "status",
                {exclusion_summary(report.unknown_board_cards, report.unknown_phase_stays, value.malformed.len())}
            }
        }
        {render_runs(&report.runs)}
        if report.boards.is_empty() {
            p { class: "muted", "This snapshot has no boards." }
        }
        for board in &report.boards {
            {render_board(board)}
        }
    }
}

fn report_percent(fraction: f64) -> String {
    if fraction == 0.0 {
        return "0.0%".to_owned();
    }
    let displayed = scarlett_core::flow::percent(fraction);
    if fraction > 0.0 && displayed == "0.0%" {
        "<0.1%".to_owned()
    } else if fraction < 1.0 && displayed == "100.0%" {
        ">99.9%".to_owned()
    } else {
        displayed
    }
}

fn render_runs(runs: &Runs) -> Element {
    let success = runs
        .success_rate
        .map_or_else(|| "Not measured".into(), report_percent);
    rsx! {
        dl { class: "metrics-tiles",
            div { dt { "Run success" } dd { "{success}" } }
            div { dt { "Runs started" } dd { "{runs.started}" } }
            div { dt { "Complete" } dd { "{runs.complete}" } }
            div { dt { "Error" } dd { "{runs.error}" } }
            div { dt { "Interrupted" } dd { "{runs.interrupted}" } }
            div { dt { "Unknown" } dd { "{runs.unknown}" } }
            div { dt { "Still running" } dd { "{runs.running}" } }
        }
        p { class: "muted", "Runs that started in the report window. Run success is complete runs over every run that is no longer running, including runs with an unknown outcome." }
    }
}

fn render_board(board: &Board) -> Element {
    let p50 = optional_duration(board.flow_time_p50_ms);
    let p85 = optional_duration(board.flow_time_p85_ms);
    let efficiency = board
        .efficiency
        .map_or_else(|| "Not measured".into(), report_percent);
    let constraint = board.constraint.as_deref().unwrap_or("Not measured");
    let flow_samples = sample_label(board.flow_time_count);
    let efficiency_samples = sample_label(board.efficiency_count);
    rsx! {
        article { key: "{board.board}", class: "flow-board",
            h3 { "{board.board}" }
            dl { class: "metrics-tiles",
                div { dt { "Terminal entries" } dd { "{board.completed}" } }
                div { dt { "Flow time p50" } dd { "{p50}" } }
                div { dt { "Flow time p85" } dd { "{p85}" } }
                div { dt { "Flow efficiency" } dd { "{efficiency}" } }
            }
            p { class: "muted", "{flow_samples}, measured from first working phase to the report’s selected terminal phase. Flow efficiency is the share of that time covered by recorded runs, for the {efficiency_samples} whose runs all have a known end." }
            p { strong { "Longest in-flow dwell: " } "{constraint}" }
            if board.phases.is_empty() {
                p { class: "muted", "No phases recorded." }
            } else {
                table { class: "overview-table",
                    caption { "Load and dwell by phase; station cycle time measures direct handoffs between working stations" }
                    thead { tr {
                        th { scope: "col", "Phase" }
                        th { scope: "col", "Type" }
                        th { scope: "col", "Open at cutoff" }
                        th { scope: "col", "Dwell" }
                        th { scope: "col", "Dwell during flow" }
                        th { scope: "col", "Median station cycle" }
                    } }
                    tbody {
                        for phase in &board.phases {
                            tr { key: "{phase.key}",
                                th { scope: "row", "{phase.key}" }
                                td { {phase.kind.label()} }
                                td { "{phase.load}" }
                                td { {duration(phase.dwell_ms)} }
                                td { {duration(phase.flow_dwell_ms)} }
                                td {
                                    if let Some(cycle) = &phase.cycle {
                                        "{duration(cycle.median_ms)} ({cycle.samples} handoffs)"
                                    } else {
                                        "Not measured"
                                    }
                                }
                            }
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
    fn exclusion_summary_uses_singular_only_for_one() {
        assert_eq!(
            exclusion_summary(1, 1, 1),
            "Excluded: 1 card on unknown boards, 1 unknown phase record, 1 malformed card."
        );
        assert_eq!(
            exclusion_summary(0, 2, 0),
            "Excluded: 0 cards on unknown boards, 2 unknown phase records, 0 malformed cards."
        );
        assert_eq!(
            exclusion_summary(2, 0, 2),
            "Excluded: 2 cards on unknown boards, 0 unknown phase records, 2 malformed cards."
        );
    }

    #[test]
    fn sample_labels_distinguish_zero_one_and_many() {
        assert_eq!(sample_label(0), "0 samples");
        assert_eq!(sample_label(1), "1 sample");
        assert_eq!(sample_label(2), "2 samples");
        assert_eq!(sample_label(u32::MAX), "4294967295 samples");
    }

    #[test]
    fn run_success_rejects_values_outside_the_fraction_domain() {
        let mut runs = Runs {
            started: 1,
            complete: 0,
            error: 1,
            interrupted: 0,
            unknown: 0,
            running: 0,
            success_rate: Some(0.0),
        };
        assert!(coherent_runs(&runs));
        runs.success_rate = Some(-5e-10);
        assert!(!coherent_runs(&runs));
        runs.complete = 1;
        runs.error = 0;
        runs.success_rate = Some(1.0);
        assert!(coherent_runs(&runs));
        runs.success_rate = Some(1.0 + 5e-10);
        assert!(!coherent_runs(&runs));
    }

    #[test]
    fn report_percent_distinguishes_partial_from_exact_endpoints() {
        assert_eq!(report_percent(0.0), "0.0%");
        assert_eq!(report_percent(1.0 / 2001.0), "<0.1%");
        assert_eq!(report_percent(0.5), "50.0%");
        assert_eq!(report_percent(2000.0 / 2001.0), ">99.9%");
        assert_eq!(report_percent(1.0), "100.0%");
    }

    #[test]
    fn success_rate_must_agree_with_exact_count_endpoints() {
        for (finished, complete, supplied) in [
            (1, 0, 5e-10),
            (1, 1, 0.9999999995),
            (u32::MAX, 1, 0.0),
            (u32::MAX, u32::MAX - 1, 1.0),
        ] {
            let mut runs = Runs {
                started: finished,
                complete,
                error: finished.saturating_sub(complete),
                interrupted: 0,
                unknown: 0,
                running: 0,
                success_rate: Some(supplied),
            };
            assert!(!coherent_runs(&runs));
            runs.success_rate = Some(f64::from(complete) / f64::from(finished));
            assert!(coherent_runs(&runs));
        }
    }

    #[test]
    fn signed_zero_does_not_display_as_negative_success() {
        assert_eq!(report_percent(-0.0), "0.0%");
    }

    fn endpoint_report_json(finished: u32, complete: u32, success_rate: Option<f64>) -> String {
        serde_json::json!({
            "report": {
                "window": {"since_ms": 0, "until_ms": 1},
                "runs": {"started":finished, "complete":complete, "error":finished.saturating_sub(complete),
                    "interrupted":0,"unknown":0,"running":0,"success_rate":success_rate},
                "boards":[], "unknown_board_cards":0,"unknown_phase_stays":0
            },
            "malformed":[]
        })
        .to_string()
    }
    #[test]
    fn local_import_rejects_contradictions_and_accepts_correct_controls() {
        let cases = [
            (1, 0, 5e-10),
            (1, 1, 0.9999999995),
            (u32::MAX, 1, 0.0),
            (u32::MAX, u32::MAX - 1, 1.0),
        ];
        let rejected: Vec<_> = cases
            .iter()
            .map(|&(f, c, r)| read_export(&endpoint_report_json(f, c, Some(r))).is_err())
            .collect();
        assert_eq!(rejected, vec![true; 4]);
        for (f, c, _) in cases {
            let r = f64::from(c) / f64::from(f);
            assert!(read_export(&endpoint_report_json(f, c, Some(r))).is_ok());
        }
        assert!(read_export(&endpoint_report_json(0, 0, None)).is_ok());
        assert!(read_export(&endpoint_report_json(0, 0, Some(0.0))).is_err());
    }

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

    #[test]
    fn run_counts_must_add_up_and_match_the_success_rate() {
        let runs = |started, unknown, running, success_rate| Runs {
            started,
            complete: 1,
            error: 1,
            interrupted: 0,
            unknown,
            running,
            success_rate,
        };
        assert!(coherent_runs(&runs(5, 2, 1, Some(0.25))));
        assert!(!coherent_runs(&runs(4, 2, 1, Some(0.25))));
        assert!(!coherent_runs(&runs(5, 2, 1, Some(0.5))));
        assert!(!coherent_runs(&runs(5, 2, 1, None)));
        assert!(!coherent_runs(&runs(1, u32::MAX, 0, Some(0.25))));
    }
}

#[cfg(test)]
mod audit_display {
    use super::*;
    use dioxus::core::{DynamicNode, NoOpMutations, TemplateNode};

    const EMPTY_EXPORT: &str = r#"{"report":{"window":{"since_ms":0,"until_ms":100},"runs":{"started":0,"complete":0,"error":0,"interrupted":0,"unknown":0,"running":0},"boards":[{"board":"Empty","completed":0,"completed_by_kind":{},"flow_time_count":0,"efficiency_count":0,"phases":[]}],"unknown_board_cards":0,"unknown_phase_stays":0},"malformed":[]}"#;

    fn empty() -> Element {
        let export = read_export(EMPTY_EXPORT).expect("valid empty board export");
        render_board(&export.report.boards[0])
    }
    fn populated() -> Element {
        let data = EMPTY_EXPORT.replace(
            r#""phases":[]"#,
            r#""phases":[{"key":"Inbox","kind":"resting","load":1,"dwell_ms":0,"flow_dwell_ms":0}]"#,
        );
        let export = read_export(&data).expect("valid populated board export");
        render_board(&export.report.boards[0])
    }

    fn observe(component: fn() -> Element) -> (usize, String) {
        let mut dom = VirtualDom::new(component);
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .rev()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut table_count = 0;
        let mut text = String::new();
        while let Some((vnode, template)) = nodes.pop() {
            match template {
                TemplateNode::Text { text: value } => text.push_str(value),
                TemplateNode::Element { tag, children, .. } => {
                    if *tag == "table" {
                        table_count += 1;
                    }
                    nodes.extend(children.iter().rev().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push_str(&value.value),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().rev().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .rev()
                                .map(move |node| (child, node))
                        }));
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, &dom) {
                            let child = child.root_node();
                            nodes.extend(
                                child.template.roots.iter().rev().map(|node| (child, node)),
                            );
                        }
                    }
                },
            }
        }
        (table_count, text)
    }

    #[test]
    fn no_empty_table() {
        let (table_count, text) = observe(empty);
        assert!(text.contains("Empty"));
        assert_eq!(
            table_count, 0,
            "zero phases should not yield an empty table"
        );
        assert!(text.contains("No phases recorded."));
    }

    fn one_sample() -> Element {
        let export = read_export(
            r#"{"report":{"window":{"since_ms":0,"until_ms":100},"runs":{"started":0,"complete":0,"error":0,"interrupted":0,"unknown":0,"running":0},"boards":[{"board":"One","completed":1,"completed_by_kind":{"Task":1},"flow_time_p50_ms":1,"flow_time_p85_ms":1,"flow_time_count":1,"efficiency":0.0,"efficiency_count":1,"phases":[{"key":"Done","kind":"terminal","load":0,"dwell_ms":0,"flow_dwell_ms":0}]}],"unknown_board_cards":0,"unknown_phase_stays":0},"malformed":[]}"#,
        )
        .expect("valid one-sample board export");
        render_board(&export.report.boards[0])
    }

    #[test]
    fn one_sample_board_uses_singular_labels() {
        let (_, text) = observe(one_sample);
        assert!(text.contains("1 sample, measured"));
        assert!(text.contains("for the 1 sample whose runs"));
        assert!(!text.contains("1 samples"));
    }

    #[test]
    fn populated_board_keeps_phase_table() {
        let (table_count, text) = observe(populated);
        assert_eq!(table_count, 1);
        assert!(text.contains("Load and dwell by phase"));
        assert!(text.contains("Inbox"));
        assert!(!text.contains("No phases recorded."));
    }
}
