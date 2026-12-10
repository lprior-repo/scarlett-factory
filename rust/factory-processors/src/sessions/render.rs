//! Port of `#render` in `tools/sessions-state-processor.js`, and the state JSON the signal carries.

use serde_json::{Map, Value, json};

use super::side::{FollowEntry, LastReport, SideEntry, UserState, Worker, escape_value};
use crate::js::Thrown;
use crate::signal::escape_text;

/// `#render(state)`: the text a user session reads.
pub fn render(state: &UserState) -> Result<String, Thrown> {
    let mut lines = Vec::new();
    if !state.side.is_empty() {
        lines.push("Side sessions you started:".to_owned());
        for row in &state.side {
            lines.push(side_line(row)?);
        }
    }
    if !state.following.is_empty() {
        lines.push("Work items you follow:".to_owned());
        for row in &state.following {
            lines.push(following_line(row)?);
        }
    }
    if state.more > 0 {
        lines.push(format!("+{} more", state.more));
    }
    if state.side.is_empty() && state.following.is_empty() {
        lines.push(
            "No side sessions are active now; reports from earlier ones stay in notification_inbox."
                .to_owned(),
        );
    }
    if state.started_side_sessions {
        lines.push(
            "A side session's report is its own account and can be wrong. Before you repeat a specific claim from it (files or tests changed, pushes, CI, review findings) or act on it (approve, request changes, merge), check that claim against the pull request or branch yourself. If you pass a report on before checking it, say that you have not checked it."
                .to_owned(),
        );
    }
    lines.push(
        "Message any of these sessions with factory_signal_session; read full reports with notification_inbox; list side sessions with factory_list_side_sessions; on a turn a person started, mute one with factory_unsubscribe_session."
            .to_owned(),
    );
    Ok(lines.join("\n"))
}

fn side_line(row: &SideEntry) -> Result<String, Thrown> {
    Ok(format!(
        "- \"{}\" (session {}): {}{}{}",
        escape_value(Some(&row.title))?,
        row.session_id,
        row.state,
        if row.muted { " (muted)" } else { "" },
        last_report_suffix(row.last_report.as_ref()),
    ))
}

fn following_line(row: &FollowEntry) -> Result<String, Thrown> {
    let worker = row.worker.as_ref().map(worker_suffix).unwrap_or_default();
    Ok(format!(
        "- {} \"{}\": {}{}{}",
        escape_text(&row.label),
        escape_value(row.title.as_ref())?,
        escape_value(Some(&row.stage))?,
        worker,
        last_report_suffix(row.last_report.as_ref()),
    ))
}

fn worker_suffix(worker: &Worker) -> String {
    let quiet = match &worker.quiet_since {
        Some(since) => format!(" but quiet since {since}"),
        None => String::new(),
    };
    format!(
        "; {} session {} {}{}",
        escape_text(&worker.role),
        worker.session_id,
        worker.state,
        quiet,
    )
}

fn last_report_suffix(last: Option<&LastReport>) -> String {
    match last {
        Some(last) => format!("; last report {} at {}", last.kind, last.at),
        None => String::new(),
    }
}

/// The state object the signal carries as `value.sessions`. Key order matches the dist.
pub fn state_json(state: &UserState) -> Value {
    json!({
        "sideSessions": state.side.iter().map(side_json).collect::<Vec<_>>(),
        "following": state.following.iter().map(following_json).collect::<Vec<_>>(),
        "more": state.more,
        "startedSideSessions": state.started_side_sessions,
    })
}

fn last_json(last: Option<&LastReport>) -> Value {
    match last {
        Some(last) => json!({ "kind": last.kind, "at": last.at }),
        None => Value::Null,
    }
}

fn side_json(row: &SideEntry) -> Value {
    json!({
        "sessionId": row.session_id,
        "title": row.title,
        "state": row.state,
        "lastReport": last_json(row.last_report.as_ref()),
        "muted": row.muted,
    })
}

fn following_json(row: &FollowEntry) -> Value {
    let mut out = Map::new();
    out.insert("workItemId".to_owned(), json!(row.work_item_id));
    out.insert("label".to_owned(), json!(row.label));
    if let Some(title) = &row.title {
        out.insert("title".to_owned(), title.clone());
    }
    out.insert("stage".to_owned(), row.stage.clone());
    out.insert(
        "worker".to_owned(),
        row.worker.as_ref().map_or(Value::Null, worker_json),
    );
    out.insert("lastReport".to_owned(), last_json(row.last_report.as_ref()));
    Value::Object(out)
}

fn worker_json(worker: &Worker) -> Value {
    json!({
        "role": worker.role,
        "sessionId": worker.session_id,
        "state": worker.state,
        "quietSince": worker.quiet_since,
    })
}
