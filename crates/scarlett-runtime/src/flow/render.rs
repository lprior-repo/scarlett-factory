use std::borrow::Cow;

use chrono::{DateTime, SecondsFormat};
use scarlett_core::flow::{BoardFlow, FlowReport, PhaseKind, RunFlow, percent};
use serde::Serialize;

#[derive(Serialize)]
struct JsonOut<'a> {
    report: &'a FlowReport,
    malformed: &'a [String],
}

fn duration(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    assert!(secs >= 0);
    let out = if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    };
    assert!(!out.is_empty());
    out
}

fn opt_duration(ms: Option<i64>) -> Cow<'static, str> {
    match ms {
        Some(ms) => Cow::Owned(duration(ms)),
        None => Cow::Borrowed("n/a"),
    }
}

fn instant(ms: i64) -> Cow<'static, str> {
    let out = match DateTime::from_timestamp_millis(ms) {
        Some(t) => Cow::Owned(t.to_rfc3339_opts(SecondsFormat::Secs, true)),
        None => Cow::Borrowed("n/a"),
    };
    assert!(!out.is_empty());
    out
}

fn kind_name(kind: PhaseKind) -> &'static str {
    let name = match kind {
        PhaseKind::Resting => "resting",
        PhaseKind::Working => "working",
        PhaseKind::Terminal => "terminal",
    };
    assert!(!name.is_empty());
    name
}

fn runs_block(runs: &RunFlow) -> String {
    let success = match runs.success_rate {
        Some(rate) => Cow::Owned(format!(
            "{} ({} of {} finished)",
            percent(rate),
            runs.complete,
            runs.started.saturating_sub(runs.running)
        )),
        None => Cow::Borrowed("n/a"),
    };
    let out = format!(
        "{:<13}{} started: {} complete, {} error, {} interrupted, {} unknown, {} running\n{:<13}{}\n",
        "runs",
        runs.started,
        runs.complete,
        runs.error,
        runs.interrupted,
        runs.unknown,
        runs.running,
        "run success",
        success
    );
    assert!(out.starts_with("runs"));
    assert!(out.ends_with('\n'));
    out
}

fn board_block(board: &BoardFlow) -> String {
    let mut out = String::new();
    out.push_str(&format!("board {}\n", board.board));
    let kinds: Vec<String> = board
        .completed_by_kind
        .iter()
        .map(|(k, n)| format!("{k} {n}"))
        .collect();
    let brackets = if kinds.is_empty() {
        String::new()
    } else {
        format!("  ({})", kinds.join(", "))
    };
    out.push_str(&format!(
        "{:<13}{}{}\n",
        "completed", board.completed, brackets
    ));
    out.push_str(&format!(
        "{:<13}p50 {}  p85 {}  (n={})\n",
        "flow time",
        opt_duration(board.flow_time_p50_ms),
        opt_duration(board.flow_time_p85_ms),
        board.flow_time_count
    ));
    let efficiency = match board.efficiency {
        Some(efficiency) => Cow::Owned(format!(
            "{} of flow time in runs  (n={})",
            percent(efficiency),
            board.efficiency_count
        )),
        None => Cow::Borrowed("n/a"),
    };
    out.push_str(&format!("{:<13}{}\n", "efficiency", efficiency));
    let constraint = match board.constraint.as_deref() {
        Some(constraint) => Cow::Owned(format!("{constraint} (most time in flow)")),
        None => Cow::Borrowed("n/a"),
    };
    out.push_str(&format!("{:<13}{}\n", "constraint", constraint));
    out.push('\n');
    let width = match board
        .phases
        .iter()
        .map(|p| p.key.chars().count().saturating_add(2))
        .max()
    {
        Some(width) => width.max(12),
        None => 12,
    };
    out.push_str(&format!(
        "{:<width$}{:<10}{:>4}  {:<10}  {}\n",
        "phase", "kind", "load", "dwell", "in flow"
    ));
    for p in &board.phases {
        out.push_str(&format!(
            "{:<width$}{:<10}{:>4}  {:<10}  {}\n",
            p.key,
            kind_name(p.kind),
            p.load,
            duration(p.dwell_ms),
            duration(p.flow_dwell_ms)
        ));
    }
    for (phase, cycle) in board.phases.iter().filter_map(|phase| phase.cycle.map(|cycle| (phase, cycle))) {
        out.push_str(&format!("station cycle {}: median {} (n={})\n", phase.key, duration(cycle.median_ms), cycle.samples));
    }
    assert!(out.ends_with('\n'));
    assert!(!out.is_empty());
    out
}

pub fn render(report: &FlowReport, malformed: &[String], json: bool) -> String {
    if json {
        let out = JsonOut { report, malformed };
        let rendered = match serde_json::to_string_pretty(&out) {
            Ok(rendered) => rendered,
            Err(_) => String::new(),
        };
        assert!(!rendered.is_empty());
        return rendered;
    }
    let mut out = format!(
        "Flow report  {} .. {}\n",
        instant(report.window.since_ms),
        instant(report.window.until_ms)
    );
    out.push_str(&runs_block(&report.runs));
    for board in &report.boards {
        out.push('\n');
        out.push_str(&board_block(board));
    }
    if report.unknown_board_cards > 0 {
        out.push_str(&format!(
            "\ncards on unknown boards: {}\n",
            report.unknown_board_cards
        ));
    }
    if report.unknown_phase_stays > 0 {
        out.push_str(&format!(
            "stays in unknown phases: {}\n",
            report.unknown_phase_stays
        ));
    }
    if !malformed.is_empty() {
        out.push_str(&format!(
            "\nmalformed cards ({}): {}\n",
            malformed.len(),
            malformed.join(", ")
        ));
    }
    assert!(!out.is_empty());
    assert!(out.starts_with("Flow report"));
    out
}
