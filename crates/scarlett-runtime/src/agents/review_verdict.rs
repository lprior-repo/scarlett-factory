use std::sync::LazyLock;

use regex::Regex;

use crate::agents::js_text::{JS_WS_CLASS, js_trim};

fn compile(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static ACTOR_ATTRIBUTION_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(r"^>[{ws}]*Opened by[{ws}]+[^{ws}]+$"))
});

static VERDICT_EVENT: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"^verdict: ?(approve|request changes|changes requested)(?-u:\b)"));

static REVIEWED_HEAD_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(
        r"(?im)^[{ws}*_>-]*reviewed head[*_]*:[*_]*[{ws}]*([^\n]*)"
    ))
});

static FULL_SHA: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(
        r"(?i)^`?([0-9a-f]{{40}}|[0-9a-f]{{64}})`?(?:[{ws}]|$)"
    ))
});

static MARKDOWN_NOISE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(r"[*_`#>{ws}]+"))
});

pub fn normalized_verdict_line(body: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = body?
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .collect();
    let first = if lines
        .first()
        .is_some_and(|line| ACTOR_ATTRIBUTION_LINE.as_ref().is_some_and(|regex| regex.is_match(line)))
    {
        lines.get(1)
    } else {
        lines.first()
    }?;
    let collapsed = MARKDOWN_NOISE.as_ref()?.replace_all(first, " ");
    Some(js_trim(&collapsed).to_lowercase())
}

pub fn requests_changes_verdict(body: Option<&str>) -> bool {
    let Some(normalized) = normalized_verdict_line(body) else {
        return false;
    };
    let rest = normalized
        .strip_prefix("verdict: ")
        .or_else(|| normalized.strip_prefix("verdict:"));
    matches!(rest, Some("request changes" | "changes requested"))
}

pub fn verdict_event_mismatch(event: &str, body: Option<&str>) -> Option<String> {
    let normalized = normalized_verdict_line(body).unwrap_or_default();
    let caps = VERDICT_EVENT.as_ref()?.captures(&normalized)?;
    let verdict = if &caps[1] == "approve" {
        "approve"
    } else {
        "request changes"
    };
    let allowed: &[&str] = if verdict == "approve" {
        &["approve"]
    } else {
        &["request-changes", "comment"]
    };
    if allowed.contains(&event) {
        return None;
    }
    let quoted = allowed
        .iter()
        .map(|e| format!("\"{e}\""))
        .collect::<Vec<_>>()
        .join(" or ");
    Some(format!(
        "Review body opens with \"Verdict: {verdict}\" but event is \"{event}\". Nothing was posted. Use event {quoted} for this body, or regenerate the body for the verdict you intend."
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewedHead {
    Absent,
    Malformed,
    Sha(String),
}

pub fn reviewed_head_from_body(body: Option<&str>) -> ReviewedHead {
    let normalized_breaks;
    let text = match body {
        Some(text) if text.contains(['\r', '\u{2028}', '\u{2029}']) => {
            normalized_breaks = text.replace(['\r', '\u{2028}', '\u{2029}'], "\n");
            normalized_breaks.as_str()
        }
        Some(text) => text,
        None => "",
    };
    let mut shas: Vec<Option<String>> = Vec::new();
    let (Some(reviewed_head), Some(full_sha)) = (REVIEWED_HEAD_LINE.as_ref(), FULL_SHA.as_ref()) else {
        return ReviewedHead::Malformed;
    };
    for caps in reviewed_head.captures_iter(text) {
        let candidate = js_trim(&caps[1]);
        let sha = full_sha.captures(candidate).map(|c| c[1].to_lowercase());
        if !shas.contains(&sha) {
            shas.push(sha);
        }
    }
    match shas.as_slice() {
        [] => ReviewedHead::Absent,
        [Some(sha)] => ReviewedHead::Sha(sha.clone()),
        [None] => ReviewedHead::Malformed,
        _ => ReviewedHead::Malformed,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewInputIssue {
    pub path: &'static str,
    pub message: String,
}

pub fn review_input_issues(
    event: &str,
    body: Option<&str>,
    commit_id: Option<&str>,
) -> Vec<ReviewInputIssue> {
    let mut issues = Vec::new();
    if event != "approve" && body.is_none_or(|b| js_trim(b).is_empty()) {
        issues.push(ReviewInputIssue {
            path: "body",
            message: "request-changes and comment reviews require a body.".to_owned(),
        });
    }
    if let Some(message) = verdict_event_mismatch(event, body) {
        issues.push(ReviewInputIssue {
            path: "body",
            message,
        });
    }
    match reviewed_head_from_body(body) {
        ReviewedHead::Malformed => issues.push(ReviewInputIssue {
            path: "body",
            message: "Every \"Reviewed head:\" line must name the same full 40- or 64-character commit SHA.".to_owned(),
        }),
        ReviewedHead::Sha(head) => {
            if let Some(commit) = commit_id.filter(|c| !c.is_empty() && c.to_lowercase() != head) {
                issues.push(ReviewInputIssue {
                    path: "commitId",
                    message: format!(
                        "Review body says \"Reviewed head: {head}\" but commitId is {commit}. Nothing was posted. Re-review the current head and regenerate the body before publishing."
                    ),
                });
            }
        }
        ReviewedHead::Absent => {}
    }
    issues
}

pub fn reviewed_head_mismatch(reviewed: &str, head_sha: Option<&str>) -> Option<String> {
    let head = head_sha.filter(|h| !h.is_empty())?;
    if head.to_lowercase() == reviewed {
        return None;
    }
    Some(format!(
        "Review body says \"Reviewed head: {reviewed}\" but the current change-request head is {head}. Nothing was posted. Re-review the current head and regenerate the body before publishing."
    ))
}
