//! Port of `review-verdict.js` and the verdict/reviewed-head rules of `session/source-control-tools.js`
//! that gate `review` tool calls before anything is posted.

use std::sync::LazyLock;

use regex::Regex;

use crate::js_text::{JS_WS_CLASS, js_trim};

fn compile(pattern: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "constant patterns, exercised by unit tests"
    )]
    Regex::new(pattern).expect("constant pattern compiles")
}

static ACTOR_ATTRIBUTION_LINE: LazyLock<Regex> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(r"^>[{ws}]*Opened by[{ws}]+[^{ws}]+$"))
});

static VERDICT_EVENT: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^verdict: ?(approve|request changes|changes requested)(?-u:\b)"));

static REVIEWED_HEAD_LINE: LazyLock<Regex> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    // JS `m` mode also breaks lines at CR, U+2028 and U+2029; those are rewritten to `\n` before matching.
    compile(&format!(
        r"(?im)^[{ws}*_>-]*reviewed head[*_]*:[*_]*[{ws}]*([^\n]*)"
    ))
});

static FULL_SHA: LazyLock<Regex> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(
        r"(?i)^`?([0-9a-f]{{40}}|[0-9a-f]{{64}})`?(?:[{ws}]|$)"
    ))
});

static MARKDOWN_NOISE: LazyLock<Regex> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(r"[*_`#>{ws}]+"))
});

/// The first non-empty line of a review body with markdown noise collapsed, lowercased.
/// A leading `> Opened by` attribution line is skipped. `None` when the body has no text.
pub fn normalized_verdict_line(body: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = body?
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .collect();
    let first = if lines
        .first()
        .is_some_and(|line| ACTOR_ATTRIBUTION_LINE.is_match(line))
    {
        lines.get(1)
    } else {
        lines.first()
    }?;
    let collapsed = MARKDOWN_NOISE.replace_all(first, " ");
    Some(js_trim(&collapsed).to_lowercase())
}

/// Whether the body's verdict line requests changes (the handoff verdict read back for factory PRs).
pub fn requests_changes_verdict(body: Option<&str>) -> bool {
    let Some(normalized) = normalized_verdict_line(body) else {
        return false;
    };
    let rest = normalized
        .strip_prefix("verdict: ")
        .or_else(|| normalized.strip_prefix("verdict:"));
    matches!(rest, Some("request changes" | "changes requested"))
}

/// Why the body's leading `Verdict:` line contradicts the submitted review event, if it does.
/// `event` is one of `approve`, `request-changes`, `comment`.
pub fn verdict_event_mismatch(event: &str, body: Option<&str>) -> Option<String> {
    let normalized = normalized_verdict_line(body).unwrap_or_default();
    let caps = VERDICT_EVENT.captures(&normalized)?;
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

/// The `Reviewed head:` declaration of a review body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewedHead {
    /// No `Reviewed head:` line.
    Absent,
    /// A line is malformed, or the lines name different commits.
    Malformed,
    /// Every line names this full lowercase commit SHA.
    Sha(String),
}

/// Reads the `Reviewed head:` lines of a body; every such line must name the same full SHA.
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
    for caps in REVIEWED_HEAD_LINE.captures_iter(text) {
        let candidate = js_trim(&caps[1]);
        let sha = FULL_SHA.captures(candidate).map(|c| c[1].to_lowercase());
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

/// A `review` input issue: the input field it is attached to and the refusal message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewInputIssue {
    pub path: &'static str,
    pub message: String,
}

/// The schema-level checks of the `review` tool input, in the order the schema reports them.
/// `commit_id` is the already-trimmed `commitId` value when present.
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

/// Execute-time check: the change request's current head must equal the body's reviewed head.
/// `head_sha` is the provider's head, `None` when the provider reports none.
pub fn reviewed_head_mismatch(reviewed: &str, head_sha: Option<&str>) -> Option<String> {
    let head = head_sha.filter(|h| !h.is_empty())?;
    if head.to_lowercase() == reviewed {
        return None;
    }
    Some(format!(
        "Review body says \"Reviewed head: {reviewed}\" but the current change-request head is {head}. Nothing was posted. Re-review the current head and regenerate the body before publishing."
    ))
}
