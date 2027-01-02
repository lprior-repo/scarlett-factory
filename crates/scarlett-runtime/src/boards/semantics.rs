use std::collections::HashMap;

use serde_json::{Value, json};

use crate::boards::board::Board;
use crate::boards::decl::ToolRuleDecl;
use crate::boards::flow::board_flow;
use scarlett_core::board_engine::factory_contract::{
    has_pull_request, is_pull_request_card, work_item_branch, work_item_branch_source,
};

const I64_MIN_BOUND: f64 = -9_223_372_036_854_775_808.0;
const I64_MAX_BOUND: f64 = 9_223_372_036_854_775_808.0;

fn saturating_i64(value: f64) -> Option<i64> {
    if value.is_nan() {
        return Some(0);
    }
    if value <= I64_MIN_BOUND {
        return Some(i64::MIN);
    }
    if value >= I64_MAX_BOUND {
        return Some(i64::MAX);
    }
    match value.trunc().to_string().parse::<i64>() {
        Ok(number) => Some(number),
        Err(_) => None,
    }
}

pub fn board_for_work_item(item: &Value) -> String {
    match item.get("board").and_then(Value::as_str) {
        Some(board) => board.to_string(),
        None => "work".to_string(),
    }
}

pub fn board_flow_for(board: Option<&Board>) -> Option<crate::boards::flow::BoardFlow> {
    board.map(board_flow)
}

pub fn intake_target(boards: &HashMap<String, Board>) -> Option<Value> {
    let target = boards.get("work").or_else(|| boards.values().next());
    target.map(|board| {
        json!({
            "board": board.id(),
            "initialPhase": board.initial_phase()
        })
    })
}

pub fn with_intake_target(boards: &HashMap<String, Board>) -> Value {
    match intake_target(boards) {
        Some(target) => json!({ "intake": target }),
        None => json!({}),
    }
}

pub fn card_board_flow(boards: &HashMap<String, Board>, item: &Value) -> Value {
    let board_id = board_for_work_item(item);
    let board = boards.get(&board_id);
    match board_flow_for(board) {
        Some(flow) => flow_value(&flow),
        None => json!({}),
    }
}

pub fn awaits_acceptance(board: Option<&Board>, stage: &str) -> bool {
    let Some(board) = board else { return false };
    let phase = board.phases().iter().find(|p| p.key == stage);
    let kind = phase.map(|p| p.kind);
    let is_resting = kind == Some(crate::boards::phase::PhaseKind::Resting);
    let flow = board_flow(board);
    let is_triage = flow.triage.as_deref() == Some(stage);
    is_resting || is_triage
}

pub fn is_pull_request_review_phase(board: Option<&Board>, stage: &str) -> bool {
    let Some(board) = board else { return false };
    let flow = board_flow(board);
    flow.pull_request_review.as_deref() == Some(stage)
}

pub fn pull_request_card_rejection(board: &Board, card: &Value, to_stage: &str) -> Option<String> {
    let flow = board_flow(board);
    let review_phase = flow.pull_request_review.as_deref()?;
    let review_name = board
        .phases()
        .iter()
        .find(|p| p.key == *review_phase)
        .map(|p| p.name.as_str());
    let review_name = match review_name {
        Some(name) => name,
        None => review_phase,
    };

    let has_pr = matches!(
        card.get("hasPullRequest").and_then(Value::as_bool),
        Some(true)
    );
    let standalone = matches!(
        card.get("standalonePullRequest").and_then(Value::as_bool),
        Some(true)
    );

    if !has_pr && to_stage == review_phase {
        return Some(format!(
            "{review_name} holds only cards with a pull request; this work item enters it once a pull request is attached to it."
        ));
    }
    if !standalone || to_stage == review_phase {
        return None;
    }

    let to_phase = board.phases().iter().find(|p| p.key == to_stage);
    let to_kind = to_phase.map(|p| p.kind);
    if to_kind != Some(crate::boards::phase::PhaseKind::Working) {
        return None;
    }

    let exits: Vec<&str> = board
        .phases()
        .iter()
        .filter(|p| p.kind == crate::boards::phase::PhaseKind::Terminal)
        .map(|p| p.key.as_str())
        .collect();
    let exits_str = exits.join(", ");
    Some(format!(
        "A pull request card is only reviewed on the {} board; it cannot enter {to_stage}. Move it to {exits_str}.",
        board.name()
    ))
}

pub fn with_board_flow(boards: &HashMap<String, Board>, item: &Value) -> Value {
    json!({ "flow": card_board_flow(boards, item) })
}

pub fn card_owns_branch(item: &Value, head_branch: Option<&str>) -> bool {
    let Some(head_branch) = head_branch else {
        return false;
    };
    let branch = work_item_branch(item);
    if branch == head_branch {
        return true;
    }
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

fn is_open_pull_request_source(source: &Value) -> bool {
    !is_settled(source)
}

fn pull_request_source_number(source: &Value) -> Option<i64> {
    let metadata = source.get("metadata").and_then(Value::as_object);
    for key in &["githubPullRequestNumber", "gitlabMergeRequestIid", "number"] {
        let key_str = *key;
        if let Some(number) = metadata
            .and_then(|m| m.get(key_str))
            .and_then(Value::as_f64)
            .filter(|n| n.fract() == 0.0 && *n > 0.0)
            .and_then(saturating_i64)
        {
            return Some(number);
        }
    }
    None
}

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
    let provider = match source.get("provider").and_then(Value::as_str) {
        Some(provider) => provider,
        None => "github",
    };
    let external_id = match source.get("externalId").and_then(Value::as_str) {
        Some(id) => id,
        None => "",
    };
    let key = format!("{provider}:{external_id}");
    !untrusted.iter().any(|u| u == &Value::String(key))
}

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

pub fn reviewed_change_request(item: &Value) -> Option<Value> {
    if is_pull_request_card(item) {
        return Some(standalone_change_request(item));
    }
    let tracked = item
        .get("metadata")
        .and_then(|m| m.get("openPullRequestNumber"))
        .and_then(Value::as_i64);
    let sources = item
        .get("workItem")
        .and_then(|wi| wi.get("sources"))
        .and_then(Value::as_array)?;
    let pull_request_sources: Vec<&Value> = sources
        .iter()
        .filter(|source| source.get("sourceType").and_then(Value::as_str) == Some("pull-request"))
        .collect();
    pull_request_sources
        .iter()
        .find(|source| {
            tracked.is_none_or(|number| pull_request_source_number(source) == Some(number))
        })
        .or_else(|| {
            pull_request_sources
                .iter()
                .find(|source| is_open_pull_request_source(source))
        })
        .or_else(|| pull_request_sources.first())
        .map(|source| sourced_change_request(source))
}

fn standalone_change_request(item: &Value) -> Value {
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
        .and_then(saturating_i64)
        .map(|number| json!(number));
    let url = item
        .get("url")
        .or_else(|| item.get("workItem").and_then(|wi| wi.get("url")));
    let url = url.and_then(Value::as_str).map(str::to_string);
    let head_branch = metadata
        .and_then(|m| m.get("headBranch"))
        .and_then(Value::as_str)
        .map(str::to_string);
    json!({
        "provider": if gitlab { "gitlab" } else { "github" },
        "number": number,
        "url": url,
        "headBranch": head_branch,
        "standalone": true
    })
}

fn sourced_change_request(source: &Value) -> Value {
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
    let integration_id = match source.get("integrationId").and_then(Value::as_str) {
        Some(id) => id,
        None => "github",
    };
    let mut result = json!({
        "provider": integration_id,
        "number": number,
        "url": url,
        "standalone": false
    });
    if let Some(hb) = head_branch {
        insert_field(&mut result, "headBranch", json!(hb));
    }
    result
}

pub fn has_recorded_verdict(item: &Value) -> bool {
    let metadata = item.get("metadata").and_then(Value::as_object);
    let covered = metadata
        .and_then(|m| m.get("reviewedPullRequestNumber"))
        .and_then(Value::as_f64);
    let change_number =
        reviewed_change_request(item).and_then(|c| c.get("number").and_then(Value::as_f64));
    if let (Some(covered), Some(change_number)) = (covered, change_number)
        && covered != change_number
    {
        return false;
    }
    let verdict = metadata
        .and_then(|m| m.get("reviewVerdict"))
        .and_then(Value::as_str);
    verdict.is_some()
}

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

pub fn resolve_phase_semantics(
    boards: &HashMap<String, Board>,
    board_id: &str,
    phase: &str,
) -> Option<Value> {
    let board = boards.get(board_id)?;
    let phase_info = board.phases().iter().find(|p| p.key == phase)?;
    Some(phase_semantics_value(phase_info))
}

fn single_work_item_phase<'a>(
    boards: &'a HashMap<String, Board>,
    item: &'a Value,
) -> Option<(&'a str, &'a Board, &'a crate::boards::phase::Phase)> {
    let mut stages = item
        .get("stages")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str);
    let stage = stages.next()?;
    if stages.next().is_some() {
        return None;
    }
    let board = boards.get(&board_for_work_item(item))?;
    let phase = board.phase(stage)?;
    Some((stage, board, phase))
}

fn role_of(phase_info: &crate::boards::phase::Phase) -> Option<&str> {
    match phase_info.kind {
        crate::boards::phase::PhaseKind::Working => phase_info.role(),
        _ => None,
    }
}

fn insert_field(value: &mut Value, key: &str, field: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_string(), field);
    }
}

fn phase_semantics_value(phase_info: &crate::boards::phase::Phase) -> Value {
    let mut value = json!({ "kind": phase_info.kind.as_str() });
    if let Some(role) = role_of(phase_info) {
        insert_field(&mut value, "role", json!(role));
    }
    value
}

pub fn resolve_board_tool_rule<'a>(
    boards: &'a HashMap<String, Board>,
    board_id: &str,
    tool_name: &str,
) -> Option<&'a ToolRuleDecl> {
    boards
        .get(board_id)?
        .tools()
        .iter()
        .find(|rule| rule.name == tool_name)
}

pub fn board_event_handlers(
    _boards: &HashMap<String, Board>,
    board_id: Option<&str>,
    _integration: &str,
) -> Option<Value> {
    let _ = board_id?;
    None
}

pub fn event_board_id(context: &Value) -> Option<String> {
    let item = context.get("item")?;
    if item.is_null() {
        return None;
    }
    let pull_request_intake = matches!(
        context.get("pullRequestIntake").and_then(Value::as_bool),
        Some(true)
    );
    if pull_request_intake {
        return None;
    }
    context
        .get("board")
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub fn rule_phase_context(boards: &HashMap<String, Board>, item: &Value) -> Option<Value> {
    let (stage, _, phase_info) = single_work_item_phase(boards, item)?;
    let mut result = json!({
        "id": stage,
        "kind": phase_info.kind.as_str(),
        "nextPhases": phase_info.next_phases,
    });
    if let Some(context) = phase_info.role() {
        insert_field(&mut result, "context", json!(context));
    }
    if let Some(role) = role_of(phase_info) {
        insert_field(&mut result, "role", json!(role));
    }
    Some(result)
}

pub fn is_terminal_work_item(boards: &HashMap<String, Board>, item: &Value) -> bool {
    single_work_item_phase(boards, item)
        .is_some_and(|(_, _, phase)| phase.kind == crate::boards::phase::PhaseKind::Terminal)
}

pub fn work_item_phase_semantics(boards: &HashMap<String, Board>, item: &Value) -> Option<Value> {
    let (_, _, phase_info) = single_work_item_phase(boards, item)?;
    Some(phase_semantics_value(phase_info))
}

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
        if kind == crate::boards::phase::PhaseKind::Working {
            return "pipeline".to_string();
        }
        if kind == crate::boards::phase::PhaseKind::Resting {
            return "queued".to_string();
        }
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
                    .find(|p| p.kind == crate::boards::phase::PhaseKind::Terminal)
                    .map(|p| p.key.as_str())
            });
        if completed.is_some_and(|c| c == stage) {
            return "completed".to_string();
        }
        "canceled".to_string()
    }
}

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

    let stages = match item.get("stages").and_then(Value::as_array) {
        Some(stages) => stages.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>(),
        None => Vec::new(),
    };
    let item_terminal = stages.iter().any(|stage| {
        matches!(
            board
                .phases()
                .iter()
                .find(|p| p.key == *stage)
                .map(|p| p.kind == crate::boards::phase::PhaseKind::Terminal),
            Some(true)
        )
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

pub fn with_board_closure(boards: &HashMap<String, Board>, item: &Value) -> Value {
    match resolve_board_closure(boards, item) {
        Some(closure) => json!({ "boardClosure": closure }),
        None => json!({}),
    }
}

pub fn rule_phase_field(boards: &HashMap<String, Board>, item: &Value) -> Value {
    if item.is_null() {
        return Value::Null;
    }
    match rule_phase_context(boards, item) {
        Some(phase) => json!({ "phase": phase }),
        None => json!({}),
    }
}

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
        let (stage, board, _) = single_work_item_phase(boards, item)?;
        if board_flow(board).pull_request_review.as_deref() != Some(stage) {
            return None;
        }
    }
    if let Some(c) = reviewed_change_request(item)
        && let Some(number) = c.get("number")
    {
        if number.is_null() {
            return None;
        }
        return Some(number.to_string());
    }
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

fn trailing_digits(value: &str) -> Option<String> {
    let start = match value
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_ascii_digit())
    {
        Some((index, c)) => index + c.len_utf8(),
        None => 0,
    };
    if start < value.len() {
        value.get(start..).map(str::to_string)
    } else {
        None
    }
}

fn flow_value(flow: &crate::boards::flow::BoardFlow) -> Value {
    let mut result = json!({
        "initialPhase": flow.initial_phase
    });
    if let Some(completed) = &flow.completed {
        insert_field(
            &mut result,
            "completed",
            json!({
                "phase": completed.phase,
                "title": completed.title
            }),
        );
    }
    if let Some(canceled) = &flow.canceled {
        insert_field(
            &mut result,
            "canceled",
            json!({
                "phase": canceled.phase,
                "title": canceled.title
            }),
        );
    }
    if let Some(triage) = &flow.triage {
        insert_field(&mut result, "triage", json!(triage));
    }
    if let Some(review) = &flow.pull_request_review {
        insert_field(&mut result, "pullRequestReview", json!(review));
    }
    if let Some(self_review) = &flow.self_review {
        insert_field(&mut result, "selfReview", json!(self_review));
    }
    if let Some(build) = &flow.build {
        insert_field(&mut result, "build", json!(build));
    }
    if let Some(role) = &flow.build_role {
        insert_field(&mut result, "buildRole", json!(role));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::reviewed_change_request;

    use serde_json::json;

    fn attached_source(number: i64) -> serde_json::Value {
        json!({
            "sourceType": "pull-request",
            "role": "attached",
            "provider": "github",
            "integrationId": "github",
            "externalId": format!("pull-request:github:9901:pull-request:{number}"),
            "url": format!("https://github.com/octo/repo/pull/{number}"),
            "state": "open",
            "metadata": {"githubPullRequestNumber": number}
        })
    }

    #[test]
    fn stale_pointer_still_reviews_the_only_attached_pull_request() {
        let item = json!({
            "board": "work",
            "stages": ["review"],
            "metadata": {"openPullRequestNumber": 11},
            "workItem": {"sources": [attached_source(12)]}
        });
        let change = reviewed_change_request(&item).expect("a valid PR source must be reviewed");
        assert_eq!(change["number"], json!(12));
    }

    #[test]
    fn pointer_mismatch_still_reviews_the_other_open_source() {
        let item = json!({
            "board": "work",
            "stages": ["review"],
            "metadata": {"openPullRequestNumber": 11},
            "workItem": {"sources": [attached_source(12), attached_source(13)]}
        });
        let change = reviewed_change_request(&item).expect("a valid PR source must be reviewed");
        assert_eq!(change["number"], json!(12));
    }

    #[test]
    fn pointer_selects_its_own_source_when_present() {
        let item = json!({
            "board": "work",
            "stages": ["review"],
            "metadata": {"openPullRequestNumber": 13},
            "workItem": {"sources": [attached_source(12), attached_source(13)]}
        });
        let change = reviewed_change_request(&item).expect("the tracked source must be reviewed");
        assert_eq!(change["number"], json!(13));
    }
}
