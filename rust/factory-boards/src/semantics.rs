//! Port of `@mastra/factory` boards semantics (`dist/boards/semantics.js`): the flow roles derived
//! from what each phase declares, plus the phase-context helpers integrations read on every event.
//!
//! The original computes `boardFlow` once per board and caches it; Rust does not need the cache
//! (no reference-counted board objects) so each call derives it fresh.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::board::Board;
use crate::flow::board_flow;
use factory_board_engine::factory_contract::{
    has_pull_request, is_pull_request_card, work_item_branch, work_item_branch_source,
};

/// Board that owns a work item. Rows created before boards were persisted carry no `board`;
/// they belong to the default board.
pub fn board_for_work_item(item: &Value) -> String {
    item.get("board")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "work".to_string())
}

/// The phases a board's pull request loop runs through.
/// Returns `None` when the board is `None` (original returns empty object).
pub fn board_flow_for(board: Option<&Board>) -> Option<crate::flow::BoardFlow> {
    board.map(board_flow)
}

/// Where integrations file new items, and where one lands when no intake route takes it.
pub fn intake_target(boards: &HashMap<String, Board>) -> Option<Value> {
    let target = boards.get("work").or_else(|| boards.values().next());
    target.map(|board| {
        json!({
            "board": board.id(),
            "initialPhase": board.initial_phase()
        })
    })
}

/// `intake_target` as a rule context field.
pub fn with_intake_target(boards: &HashMap<String, Board>) -> Value {
    match intake_target(boards) {
        Some(target) => json!({ "intake": target }),
        None => json!({}),
    }
}

/// `boardFlow` of the board a card sits on.
pub fn card_board_flow(boards: &HashMap<String, Board>, item: &Value) -> Value {
    let board_id = board_for_work_item(item);
    let board = boards.get(&board_id);
    match board_flow_for(board) {
        Some(flow) => flow_value(&flow),
        None => json!({}),
    }
}

/// Whether a card in `stage` is still waiting for someone to accept it.
pub fn awaits_acceptance(board: Option<&Board>, stage: &str) -> bool {
    let Some(board) = board else { return false };
    let phase = board.phases().iter().find(|p| p.key == stage);
    let kind = phase.map(|p| p.kind);
    let is_resting = kind == Some(crate::phase::PhaseKind::Resting);
    let flow = board_flow(board);
    let is_triage = flow.triage.as_deref() == Some(stage);
    is_resting || is_triage
}

/// Whether `stage` is the phase where the board reviews pull requests.
pub fn is_pull_request_review_phase(board: Option<&Board>, stage: &str) -> bool {
    let Some(board) = board else { return false };
    let flow = board_flow(board);
    flow.pull_request_review.as_deref() == Some(stage)
}

/// Why a move breaks the shape of a card on a board with a pull request loop.
pub fn pull_request_card_rejection(board: &Board, card: &Value, to_stage: &str) -> Option<String> {
    let flow = board_flow(board);
    let review_phase = flow.pull_request_review.as_deref()?;
    let review_name = board
        .phases()
        .iter()
        .find(|p| p.key == *review_phase)
        .map(|p| p.name.as_str())
        .unwrap_or(review_phase);

    let has_pr = card
        .get("hasPullRequest")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let standalone = card
        .get("standalonePullRequest")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if !has_pr && to_stage == review_phase {
        return Some(format!(
            "{review_name} holds only cards with a pull request; this work item enters it once a pull request is attached to it."
        ));
    }
    if !standalone || to_stage == review_phase {
        return None;
    }

    // Check if to_stage is working
    let to_phase = board.phases().iter().find(|p| p.key == to_stage);
    let to_kind = to_phase.map(|p| p.kind);
    if to_kind != Some(crate::phase::PhaseKind::Working) {
        return None;
    }

    let exits: Vec<String> = board
        .phases()
        .iter()
        .filter(|p| p.kind == crate::phase::PhaseKind::Terminal)
        .map(|p| p.key.clone())
        .collect();
    let exits_str = exits.join(", ");
    Some(format!(
        "A pull request card is only reviewed on the {} board; it cannot enter {to_stage}. Move it to {exits_str}.",
        board.name()
    ))
}

/// `{ flow }` for spreading into an integration rule context.
pub fn with_board_flow(boards: &HashMap<String, Board>, item: &Value) -> Value {
    json!({ "flow": card_board_flow(boards, item) })
}

/// Whether a pull request from `headBranch` was opened by the card's own sessions.
pub fn card_owns_branch(item: &Value, head_branch: Option<&str>) -> bool {
    let Some(head_branch) = head_branch else {
        return false;
    };
    let branch = work_item_branch(item);
    if branch == head_branch {
        return true;
    }
    // Check session branches
    let sessions = item.get("sessions").and_then(Value::as_object);
    if let Some(sessions) = sessions {
        for session in sessions.values() {
            if session.get("branch").and_then(Value::as_str) == Some(head_branch) {
                return true;
            }
        }
    }
    false
}

/// Whether a source is settled: merged, or closed.
fn is_settled(source: &Value) -> bool {
    let state = source.get("state").and_then(Value::as_str).or_else(|| {
        source
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get("state"))
            .and_then(Value::as_str)
    });
    let merged = source
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| m.get("merged"))
        == Some(&Value::Bool(true));
    state == Some("merged") || merged || state == Some("closed")
}

/// Whether a source is still open.
fn is_open_pull_request_source(source: &Value) -> bool {
    !is_settled(source)
}

/// The pull request number a source names.
fn pull_request_source_number(source: &Value) -> Option<i64> {
    let metadata = source.get("metadata").and_then(Value::as_object);
    for key in &["githubPullRequestNumber", "gitlabMergeRequestIid", "number"] {
        let key_str = *key;
        if let Some(f) = metadata
            .and_then(|m| m.get(key_str))
            .and_then(Value::as_f64)
            .filter(|n| n.fract() == 0.0 && *n > 0.0)
        {
            return Some(f as i64);
        }
    }
    None
}

/// Whether a source is trusted.
fn trusted_pull_request_source(item: &Value, source: &Value) -> bool {
    let metadata = match item.get("metadata").and_then(Value::as_object) {
        Some(m) => m,
        None => return true,
    };
    let untrusted = match metadata
        .get("untrustedPullRequests")
        .and_then(Value::as_array)
    {
        Some(u) => u,
        None => return true,
    };
    let key = format!(
        "{}:{}",
        source
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("github"),
        source
            .get("externalId")
            .and_then(Value::as_str)
            .unwrap_or("")
    );
    !untrusted.iter().any(|u| u == &Value::String(key.clone()))
}

/// The newest open pull request the card's own sessions opened, other than `except`.
pub fn newest_owned_open_pull_request_number(item: &Value, except: Option<i64>) -> Option<i64> {
    let sources = item
        .get("workItem")
        .and_then(|wi| wi.get("sources"))
        .and_then(Value::as_array)?;

    let mut last: Option<i64> = None;
    for source in sources {
        let source_type = source.get("sourceType").and_then(Value::as_str);
        if source_type != Some("pull-request") {
            continue;
        }
        if !is_open_pull_request_source(source) {
            continue;
        }
        let number = match pull_request_source_number(source) {
            Some(n) => n,
            None => continue,
        };
        if except == Some(number) {
            continue;
        }
        if !trusted_pull_request_source(item, source) {
            continue;
        }
        let head_branch = source
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get("headBranch"))
            .and_then(Value::as_str);
        if head_branch.is_none() {
            continue;
        }
        if !card_owns_branch(item, head_branch) {
            continue;
        }
        last = Some(number);
    }
    last
}

/// What a PR review on this card reviews.
pub fn reviewed_change_request(item: &Value) -> Option<Value> {
    if is_pull_request_card(item) {
        let metadata = item
            .get("workItem")
            .and_then(|wi| wi.get("metadata"))
            .and_then(Value::as_object);
        let gitlab = item.get("source").and_then(Value::as_str) == Some("gitlab-pr");
        let number_key = if gitlab {
            "gitlabMergeRequestIid"
        } else {
            "githubPullRequestNumber"
        };
        let value = metadata
            .and_then(|m| m.get(number_key))
            .or_else(|| metadata.and_then(|m| m.get("number")));
        let number = value
            .and_then(Value::as_f64)
            .filter(|n| n.fract() == 0.0 && *n > 0.0)
            .map(|n| json!(n as i64));
        let url = item
            .get("url")
            .or_else(|| item.get("workItem").and_then(|wi| wi.get("url")));
        let url = url.and_then(Value::as_str).map(str::to_string);
        let head_branch = metadata
            .and_then(|m| m.get("headBranch"))
            .and_then(Value::as_str)
            .map(str::to_string);
        return Some(json!({
            "provider": if gitlab { "gitlab" } else { "github" },
            "number": number,
            "url": url,
            "headBranch": head_branch,
            "standalone": true
        }));
    }
    let sources = item
        .get("workItem")
        .and_then(|wi| wi.get("sources"))
        .and_then(Value::as_array)?;
    for source in sources {
        let source_type = source.get("sourceType").and_then(Value::as_str);
        if source_type != Some("pull-request") {
            continue;
        }
        let number = pull_request_source_number(source);
        let url = source
            .get("url")
            .and_then(Value::as_str)
            .map(str::to_string);
        let head_branch = source
            .get("metadata")
            .and_then(Value::as_object)
            .and_then(|m| m.get("headBranch"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let integration_id = source
            .get("integrationId")
            .and_then(Value::as_str)
            .unwrap_or("github");
        let mut result = json!({
            "provider": integration_id,
            "number": number,
            "url": url,
            "standalone": false
        });
        if let Some(hb) = head_branch {
            result["headBranch"] = json!(hb);
        }
        return Some(result);
    }
    None
}

/// Whether a pass already recorded a verdict on `change`.
#[allow(clippy::collapsible_if)]
pub fn has_recorded_verdict(item: &Value) -> bool {
    let metadata = item.get("metadata").and_then(Value::as_object);
    let covered = metadata
        .and_then(|m| m.get("reviewedPullRequestNumber"))
        .and_then(Value::as_f64);
    let change = reviewed_change_request(item);
    let change_number = if let Some(c) = change {
        c.get("number").and_then(Value::as_f64)
    } else {
        None
    };
    if let Some(covered) = covered {
        if let Some(change_number) = change_number {
            if covered != change_number {
                return false;
            }
        }
    }
    let verdict = metadata
        .and_then(|m| m.get("reviewVerdict"))
        .and_then(Value::as_str);
    verdict.is_some()
}

/// Whether the rule's card carries a change request its board reviews.
pub fn reviews_pull_request(context: &Value) -> bool {
    let flow = context.get("flow");
    if flow.is_none() {
        return false;
    }
    let review = flow
        .and_then(|f| f.get("pullRequestReview"))
        .and_then(Value::as_str);
    if review.is_none() {
        return false;
    }
    let item = match context.get("item") {
        Some(i) => i,
        None => return false,
    };
    has_pull_request(item)
}

/// What the installed board says `phase` means.
pub fn resolve_phase_semantics(
    boards: &HashMap<String, Board>,
    board_id: &str,
    phase: &str,
) -> Option<Value> {
    let board = boards.get(board_id)?;
    let phase_info = board.phases().iter().find(|p| p.key == phase)?;
    let result = json!({
        "kind": phase_info.kind.as_str(),
        "role": phase_info.runner_context.as_deref().unwrap_or("builder")
    });
    Some(result)
}

/// Tool-result rule the installed board declares for `toolName`.
pub fn resolve_board_tool_rule(
    boards: &HashMap<String, Board>,
    board_id: &str,
    tool_name: &str,
) -> Option<String> {
    let board = boards.get(board_id)?;
    for phase in board.phases() {
        if phase.kind == crate::phase::PhaseKind::Working
            && phase.tools.iter().any(|t| t == tool_name)
        {
            // Return the first next phase, which is the target of the tool
            if !phase.next_phases.is_empty() {
                return Some(phase.next_phases[0].clone());
            }
            return Some(phase.key.clone());
        }
    }
    None
}

/// Integration event handlers the installed board declares for cards on it.
/// Returns None when the board is not installed or has no events.
pub fn board_event_handlers(
    _boards: &HashMap<String, Board>,
    board_id: Option<&str>,
    _integration: &str,
) -> Option<Value> {
    // The Rust Board struct does not carry events; original returns undefined.
    let _ = board_id?;
    None
}

/// Board whose event handlers answer an integration evaluation.
pub fn event_board_id(context: &Value) -> Option<String> {
    let item = context.get("item")?;
    if item.is_null() {
        return None;
    }
    let pull_request_intake = context
        .get("pullRequestIntake")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if pull_request_intake {
        return None;
    }
    context
        .get("board")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// What a card's single current phase means on its installed board.
pub fn rule_phase_context(boards: &HashMap<String, Board>, item: &Value) -> Option<Value> {
    let stages = item
        .get("stages")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
    if stages.len() != 1 {
        return None;
    }
    let stage = stages[0];
    let board_id = board_for_work_item(item);
    let board = boards.get(&board_id)?;
    let phase_info = board.phases().iter().find(|p| p.key == stage)?;
    let next_phases = if phase_info.kind == crate::phase::PhaseKind::Resting {
        vec![]
    } else {
        phase_info.next_phases.clone()
    };
    let result = json!({
        "id": stage,
        "kind": phase_info.kind.as_str(),
        "context": phase_info.runner_context.as_deref().unwrap_or("builder"),
        "role": phase_info.runner_context.as_deref().unwrap_or("builder"),
        "nextPhases": next_phases
    });
    Some(result)
}

/// Whether a persisted card has finished, judged by the board it sits on.
pub fn is_terminal_work_item(boards: &HashMap<String, Board>, item: &Value) -> bool {
    let semantics = work_item_phase_semantics(boards, item);
    if let Some(semantics) = semantics {
        return semantics.get("kind").and_then(Value::as_str) == Some("terminal");
    }
    false
}

/// Semantics of the single stage a work item currently occupies.
pub fn work_item_phase_semantics(boards: &HashMap<String, Board>, item: &Value) -> Option<Value> {
    let stages = item
        .get("stages")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
    if stages.len() != 1 {
        return None;
    }
    let stage = stages[0];
    let board_id = board_for_work_item(item);
    let board = boards.get(&board_id)?;
    let phase_info = board.phases().iter().find(|p| p.key == stage)?;
    let result = json!({
        "kind": phase_info.kind.as_str(),
        "role": phase_info.runner_context.as_deref().unwrap_or("builder")
    });
    Some(result)
}

/// Flow-metric outcomes of each board's phases.
#[allow(clippy::collapsible_if)]
pub fn board_phase_outcomes(boards: &HashMap<String, Board>) -> impl Fn(&Value, &str) -> String {
    move |item, stage| {
        let board_id = board_for_work_item(item);
        let board = boards.get(&board_id);
        let kind = board
            .and_then(|b| b.phases().iter().find(|p| p.key == stage))
            .map(|p| p.kind);
        if board.is_none() || kind.is_none() {
            return "pipeline".to_string();
        }
        let kind = match kind {
            Some(k) => k,
            None => return "pipeline".to_string(),
        };
        if kind == crate::phase::PhaseKind::Working {
            return "pipeline".to_string();
        }
        if kind == crate::phase::PhaseKind::Resting {
            return "queued".to_string();
        }
        // Terminal
        let board = match boards.get(&board_id) {
            Some(b) => b,
            None => return "canceled".to_string(),
        };
        let completed = board
            .source_closed()
            .map(|sc| sc.completed.as_str())
            .or_else(|| {
                board
                    .phases()
                    .iter()
                    .find(|p| p.kind == crate::phase::PhaseKind::Terminal)
                    .map(|p| p.key.as_str())
            });
        if let Some(completed) = completed {
            if stage == completed {
                return "completed".to_string();
            }
        }
        "canceled".to_string()
    }
}

/// Where source-closed rules send a persisted card.
#[allow(clippy::collapsible_if)]
pub fn resolve_board_closure(boards: &HashMap<String, Board>, item: &Value) -> Option<Value> {
    let board_id = board_for_work_item(item);
    let board = boards.get(&board_id)?;
    let source_closed = board.source_closed()?;
    let completed_phase = board
        .phases()
        .iter()
        .find(|p| p.key == source_closed.completed)?;
    let canceled_phase = board
        .phases()
        .iter()
        .find(|p| p.key == source_closed.canceled)?;

    let stages = item
        .get("stages")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();
    let item_terminal = stages.iter().any(|stage| {
        board
            .phases()
            .iter()
            .find(|p| p.key == *stage)
            .map(|p| p.kind == crate::phase::PhaseKind::Terminal)
            .unwrap_or(false)
    });

    Some(json!({
        "boardTitle": board.name(),
        "completed": {
            "phase": source_closed.completed,
            "title": completed_phase.name
        },
        "canceled": {
            "phase": source_closed.canceled,
            "title": canceled_phase.name
        },
        "itemTerminal": item_terminal
    }))
}

/// Rule-context fragment carrying the card's `boardClosure`.
#[allow(clippy::collapsible_if)]
pub fn with_board_closure(boards: &HashMap<String, Board>, item: &Value) -> Value {
    match resolve_board_closure(boards, item) {
        Some(closure) => json!({ "boardClosure": closure }),
        None => json!({}),
    }
}

/// `{ phase }` for spreading into an integration rule context.
pub fn rule_phase_field(boards: &HashMap<String, Board>, item: &Value) -> Value {
    if item.is_null() {
        return Value::Null;
    }
    match rule_phase_context(boards, item) {
        Some(phase) => json!({ "phase": phase }),
        None => json!({}),
    }
}

/// The change request a review session on this card may publish checks for.
#[allow(clippy::collapsible_if)]
pub fn bound_change_request_number(
    boards: &HashMap<String, Board>,
    item: &Value,
) -> Option<String> {
    let external_source = item.get("externalSource");
    let branch_source = work_item_branch_source(external_source);
    let has_branch_source = branch_source != "manual";
    let is_pr = has_branch_source
        && ["github-pr", "gitlab-pr", "github-issue", "gitlab-issue"]
            .iter()
            .any(|s| branch_source == *s);
    if !is_pr {
        let stages = item
            .get("stages")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>())
            .unwrap_or_default();
        if stages.len() != 1 {
            return None;
        }
        let flow = card_board_flow(boards, item);
        let review = flow.get("pullRequestReview").and_then(Value::as_str);
        if review != Some(stages[0]) {
            return None;
        }
    }
    let change = reviewed_change_request(item);
    if let Some(c) = change {
        if let Some(number) = c.get("number") {
            if number.is_null() {
                return None;
            }
            return Some(number.to_string());
        }
    }
    // Fallback: trailing digits of external ID
    let external_id = external_source
        .and_then(|es| es.get("externalId"))
        .and_then(Value::as_str);
    if let Some(external_id) = external_id {
        let digits = trailing_digits(external_id);
        if let Some(digits) = digits {
            return Some(digits);
        }
    }
    None
}

/// The run of digits ending `value`.
fn trailing_digits(value: &str) -> Option<String> {
    let mut start = value.len();
    let bytes = value.as_bytes();
    while start > 0 && bytes[start - 1].is_ascii_digit() {
        start -= 1;
    }
    if start < value.len() {
        Some(value[start..].to_string())
    } else {
        None
    }
}

// Helper to serialize a BoardFlow to JSON
fn flow_value(flow: &crate::flow::BoardFlow) -> Value {
    let mut result = json!({
        "initialPhase": flow.initial_phase
    });
    if let Some(completed) = &flow.completed {
        result["completed"] = json!({
            "phase": completed.phase,
            "title": completed.title
        });
    }
    if let Some(canceled) = &flow.canceled {
        result["canceled"] = json!({
            "phase": canceled.phase,
            "title": canceled.title
        });
    }
    if let Some(triage) = &flow.triage {
        result["triage"] = json!(triage);
    }
    if let Some(review) = &flow.pull_request_review {
        result["pullRequestReview"] = json!(review);
    }
    if let Some(self_review) = &flow.self_review {
        result["selfReview"] = json!(self_review);
    }
    if let Some(build) = &flow.build {
        result["build"] = json!(build);
    }
    if let Some(role) = &flow.build_role {
        result["buildRole"] = json!(role);
    }
    result
}
