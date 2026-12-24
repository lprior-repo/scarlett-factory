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
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn opt_duration(ms: Option<i64>) -> String {
    ms.map_or_else(|| "n/a".to_owned(), duration)
}

fn instant(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_else(|| "n/a".to_owned())
}

fn kind_name(kind: PhaseKind) -> &'static str {
    match kind {
        PhaseKind::Resting => "resting",
        PhaseKind::Working => "working",
        PhaseKind::Terminal => "terminal",
    }
}

fn runs_block(runs: &RunFlow) -> String {
    let success = runs.success_rate.map_or_else(
        || "n/a".to_owned(),
        |rate| {
            format!(
                "{} ({} of {} finished)",
                percent(rate),
                runs.complete,
                runs.started.saturating_sub(runs.running)
            )
        },
    );
    format!(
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
    )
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
    let efficiency = board.efficiency.map_or_else(
        || "n/a".to_owned(),
        |e| {
            format!(
                "{} of flow time in runs  (n={})",
                percent(e),
                board.efficiency_count
            )
        },
    );
    out.push_str(&format!("{:<13}{}\n", "efficiency", efficiency));
    let constraint = board
        .constraint
        .as_deref()
        .map_or_else(|| "n/a".to_owned(), |c| format!("{c} (most time in flow)"));
    out.push_str(&format!("{:<13}{}\n", "constraint", constraint));
    out.push('\n');
    let width = board
        .phases
        .iter()
        .map(|p| p.key.chars().count().saturating_add(2))
        .max()
        .unwrap_or(0)
        .max(12);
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
    out
}

pub fn render(report: &FlowReport, malformed: &[String], json: bool) -> String {
    if json {
        let out = JsonOut { report, malformed };
        return serde_json::to_string_pretty(&out).unwrap_or_default();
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
    out
}
