use crate::js_date::parse_js_date;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::js::{is_js_whitespace, js_trim};

pub use scarlett_core::contracts::github_review_duration::format_duration;

pub const REVIEW_STATUS_COMMENT_MARKER: &str = "<!-- scarlett-factory-review-status -->";

const STATE_PREFIX: &str = "<!-- scarlett-factory-review-status:state ";
const STATE_SUFFIX: &str = " -->";
const ANIMATION_WIDTH: u32 = 360;
const INLINE_CODE_MAX: usize = 300;
const FOOTER_SEPARATOR: &str = " \u{00B7} ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewStatusPhase {
    Queued,
    Reviewing,
    Retrying,
    Completed,
    Failed,
    Cancelled,
}

impl ReviewStatusPhase {
    fn rank(self) -> u8 {
        match self {
            Self::Queued => 0,
            Self::Reviewing => 1,
            Self::Retrying => 2,
            Self::Completed | Self::Failed | Self::Cancelled => 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatusState {
    pub run: String,
    pub requested_at: String,
    pub generation: u64,
    pub attempt: u64,
    pub phase: ReviewStatusPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatusStats {
    #[serde(default)]
    pub verdict: Option<String>,
    #[serde(default)]
    pub reviewed_head_sha: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatusView {
    pub state: ReviewStatusState,
    #[serde(default)]
    pub stats: Option<ReviewStatusStats>,
    #[serde(default)]
    pub reason: Option<String>,
    pub reviewer_name: String,
    #[serde(default)]
    pub repository: Option<String>,
    pub gif_url: String,
    #[serde(default)]
    pub gif_dark_url: Option<String>,
}

fn is_safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-'))
}

fn is_commit_sha(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64)
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

fn is_timestamp(value: &str) -> bool {
    is_safe_token(value) && parse_js_date(value).is_some()
}

fn as_count(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    if number.fract() == 0.0 && number >= 0.0 {
        Some(number as u64)
    } else {
        None
    }
}

fn parse_phase(value: &str) -> Option<ReviewStatusPhase> {
    match value {
        "queued" => Some(ReviewStatusPhase::Queued),
        "reviewing" => Some(ReviewStatusPhase::Reviewing),
        "retrying" => Some(ReviewStatusPhase::Retrying),
        "completed" => Some(ReviewStatusPhase::Completed),
        "failed" => Some(ReviewStatusPhase::Failed),
        "cancelled" => Some(ReviewStatusPhase::Cancelled),
        _ => None,
    }
}

fn is_repository_slug(repository: &str) -> bool {
    let mut parts = repository.split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let name = match (parts.next(), parts.next()) {
        (None, None) => None,
        (Some(name), None) => Some(name),
        _ => return false,
    };
    let segment = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    segment(owner) && name.is_none_or(segment)
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn inline_code(text: &str) -> String {
    let mut flattened = String::with_capacity(text.len());
    let mut in_run = false;
    for character in text.chars() {
        if matches!(character, '\r' | '\n' | '\t') {
            if !in_run {
                flattened.push(' ');
                in_run = true;
            }
        } else {
            in_run = false;
            flattened.push(if character == '`' { '\'' } else { character });
        }
    }
    let flat = js_trim(&flattened);
    if flat.len() > INLINE_CODE_MAX && flat.encode_utf16().count() > INLINE_CODE_MAX {
        let mut units = 0;
        for (index, character) in flat.char_indices() {
            let next = units + character.len_utf16();
            if next >= INLINE_CODE_MAX {
                let partial = if next == INLINE_CODE_MAX && character.len_utf16() == 2 {
                    "\u{fffd}"
                } else {
                    ""
                };
                return format!("`{}{partial}\u{2026}`", &flat[..index]);
            }
            units = next;
        }
    }
    format!("`{flat}`")
}

fn strip_ms(started_at: &str) -> String {
    let Some(without_zulu) = started_at.strip_suffix('Z') else {
        return started_at.to_owned();
    };
    let Some(dot) = without_zulu.rfind('.') else {
        return started_at.to_owned();
    };
    let (head, tail) = without_zulu.split_at(dot);
    let Some(fraction) = tail.strip_prefix('.') else {
        return started_at.to_owned();
    };
    if !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit()) {
        format!("{head}Z")
    } else {
        started_at.to_owned()
    }
}

fn capitalize_first(line: &str) -> String {
    let mut characters = line.chars();
    match characters.next() {
        Some(first) => {
            let mut capitalized = first.to_uppercase().collect::<String>();
            capitalized.push_str(characters.as_str());
            capitalized
        }
        None => String::new(),
    }
}

fn html_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn commit_link(sha: &str, repository: Option<&str>) -> String {
    let code = format!("`{}`", short_sha(sha));
    let Some(repository) = repository.filter(|repository| is_repository_slug(repository)) else {
        return code;
    };
    format!("[{code}](https://github.com/{repository}/commit/{sha})")
}

fn state_line(state: &ReviewStatusState) -> String {
    let json = serde_json::to_string(state).unwrap_or_default();
    format!("{STATE_PREFIX}{json}{STATE_SUFFIX}")
}

fn animation(view: &ReviewStatusView) -> Vec<String> {
    let image = format!(
        "<img src=\"{}\" alt=\"{}\" width=\"{ANIMATION_WIDTH}\">",
        html_attribute(&view.gif_url),
        html_attribute(&gif_alt_text(&view.reviewer_name))
    );
    match view.gif_dark_url.as_deref().filter(|url| !url.is_empty()) {
        None => vec![image],
        Some(dark) => vec![
            "<picture>".to_owned(),
            format!(
                "  <source media=\"(prefers-color-scheme: dark)\" srcset=\"{}\">",
                html_attribute(dark)
            ),
            format!(
                "  <source media=\"(prefers-color-scheme: light)\" srcset=\"{}\">",
                html_attribute(&view.gif_url)
            ),
            format!("  {image}"),
            "</picture>".to_owned(),
        ],
    }
}

fn alert_type(view: &ReviewStatusView) -> &'static str {
    match view.state.phase {
        ReviewStatusPhase::Queued | ReviewStatusPhase::Reviewing => "NOTE",
        ReviewStatusPhase::Retrying | ReviewStatusPhase::Cancelled => "WARNING",
        ReviewStatusPhase::Failed => "CAUTION",
        ReviewStatusPhase::Completed => {
            if view
                .stats
                .as_ref()
                .and_then(|stats| stats.verdict.as_deref())
                == Some("approve")
            {
                "TIP"
            } else {
                "IMPORTANT"
            }
        }
    }
}

fn final_heading(view: &ReviewStatusView) -> &'static str {
    match view.state.phase {
        ReviewStatusPhase::Failed => "### \u{274C} Review failed",
        ReviewStatusPhase::Cancelled => "### \u{23F9}\u{FE0F} Review cancelled",
        _ => match view
            .stats
            .as_ref()
            .and_then(|stats| stats.verdict.as_deref())
        {
            Some("approve") => "### \u{2705} Review complete: approved",
            Some("request changes") => "### \u{1F501} Review complete: changes requested",
            _ => "### \u{2611}\u{FE0F} Review finished",
        },
    }
}

fn footer(view: &ReviewStatusView) -> Vec<String> {
    let state = &view.state;
    let stats = view.stats.as_ref();
    let mut parts: Vec<String> = Vec::new();
    if matches!(
        state.phase,
        ReviewStatusPhase::Completed | ReviewStatusPhase::Failed | ReviewStatusPhase::Cancelled
    ) {
        let reviewed_head = stats
            .and_then(|stats| stats.reviewed_head_sha.as_deref())
            .filter(|sha| !sha.is_empty());
        let verdict = stats
            .and_then(|stats| stats.verdict.as_deref())
            .filter(|verdict| !verdict.is_empty());
        match (reviewed_head, verdict) {
            (Some(sha), Some(_)) if state.phase == ReviewStatusPhase::Completed => {
                parts.push(format!(
                    "Reviewed {}",
                    commit_link(sha, view.repository.as_deref())
                ));
            }
            _ => {
                if let Some(head) = state.head.as_deref().filter(|head| !head.is_empty()) {
                    parts.push(format!(
                        "Started on {}",
                        commit_link(head, view.repository.as_deref())
                    ));
                }
            }
        }
        if let Some(duration) = stats.and_then(|stats| stats.duration_ms) {
            parts.push(format!("took {}", format_duration(duration)));
        }
    }
    if let Some(session) = state
        .session
        .as_deref()
        .filter(|session| !session.is_empty())
    {
        parts.push(format!("[Factory session]({session})"));
    }
    if parts.is_empty() {
        return Vec::new();
    }
    let line = parts.join(FOOTER_SEPARATOR);
    vec![
        String::new(),
        format!("<sub>{}</sub>", capitalize_first(&line)),
    ]
}

fn status_lines(view: &ReviewStatusView) -> Vec<String> {
    let state = &view.state;
    let reviewer = &view.reviewer_name;
    match state.phase {
        ReviewStatusPhase::Queued => vec![
            "### \u{23F3} Review queued".to_owned(),
            String::new(),
            format!(
                "{reviewer} accepted the review request. The review has not started yet; \
                 this comment updates when it does."
            ),
        ],
        ReviewStatusPhase::Retrying => {
            let reason = match view.reason.as_deref() {
                Some(reason) if !reason.is_empty() => format!(": {}", inline_code(reason)),
                _ => ".".to_owned(),
            };
            vec![
                "### \u{23F3} Review queued for retry".to_owned(),
                String::new(),
                format!("The last attempt did not finish{reason}"),
                format!(
                    "{reviewer} retries automatically; this comment updates when the next \
                     attempt starts."
                ),
            ]
        }
        ReviewStatusPhase::Reviewing => {
            let since = match state.started_at.as_deref() {
                Some(started_at) if !started_at.is_empty() => {
                    format!(" since {}", strip_ms(started_at))
                }
                _ => String::new(),
            };
            let head = match state.head.as_deref().filter(|head| !head.is_empty()) {
                Some(head) => format!(" on `{}`", short_sha(head)),
                None => String::new(),
            };
            let mut lines = vec!["### Reviewing\u{2026}".to_owned(), String::new()];
            lines.extend(animation(view));
            lines.push(String::new());
            lines.push(format!(
                "{reviewer} is reviewing this pull request{head}{since}. This comment updates \
                 when the review finishes."
            ));
            lines.extend(footer(view));
            lines
        }
        ReviewStatusPhase::Completed => {
            let mut lines = vec![final_heading(view).to_owned()];
            let recorded_verdict = view
                .stats
                .as_ref()
                .and_then(|stats| stats.verdict.as_deref())
                .is_some_and(|verdict| !verdict.is_empty());
            if !recorded_verdict {
                lines.push(String::new());
                lines.push(
                    "The review run ended without recording a verdict for this pass.".to_owned(),
                );
            }
            lines.extend(footer(view));
            lines
        }
        ReviewStatusPhase::Failed => {
            let reason = match view.reason.as_deref() {
                Some(reason) if !reason.is_empty() => format!(": {}", inline_code(reason)),
                _ => ".".to_owned(),
            };
            let mut lines = vec![
                final_heading(view).to_owned(),
                String::new(),
                format!("The review did not finish{reason}"),
                String::new(),
                format!("Request a review from {reviewer} again to retry."),
            ];
            lines.extend(footer(view));
            lines
        }
        ReviewStatusPhase::Cancelled => {
            let mut lines = vec![
                final_heading(view).to_owned(),
                String::new(),
                "This review pass was replaced before it finished, either by a newer review \
                 request or because the pull request moved on."
                    .to_owned(),
            ];
            lines.extend(footer(view));
            lines
        }
    }
}

#[must_use]
pub fn parse_review_status_state(body: Option<&str>) -> Option<ReviewStatusState> {
    let body = body?;
    if body.is_empty() {
        return None;
    }
    let start = body.find(STATE_PREFIX)?;
    let json_start = start + STATE_PREFIX.len();
    let after_prefix = body.get(json_start..)?;
    let suffix_offset = after_prefix.find(STATE_SUFFIX)?;
    let json_end = json_start + suffix_offset;
    let raw: Value = serde_json::from_str(body.get(json_start..json_end)?).ok()?;
    let run = raw
        .get("run")
        .and_then(Value::as_str)
        .filter(|run| is_safe_token(run))?;
    let requested_at = raw
        .get("requestedAt")
        .and_then(Value::as_str)
        .filter(|stamp| is_timestamp(stamp))?;
    let phase = raw
        .get("phase")
        .and_then(Value::as_str)
        .and_then(parse_phase)?;
    let generation = raw.get("generation").and_then(as_count)?;
    let attempt = raw.get("attempt").and_then(as_count)?;
    let started_at = raw
        .get("startedAt")
        .and_then(Value::as_str)
        .filter(|stamp| is_timestamp(stamp))
        .map(str::to_owned);
    let head = raw
        .get("head")
        .and_then(Value::as_str)
        .filter(|sha| is_commit_sha(sha))
        .map(str::to_owned);
    let session = raw
        .get("session")
        .and_then(Value::as_str)
        .filter(|url| is_session_url(url))
        .map(str::to_owned);
    Some(ReviewStatusState {
        run: run.to_owned(),
        requested_at: requested_at.to_owned(),
        generation,
        attempt,
        phase,
        started_at,
        head,
        session,
    })
}

#[must_use]
pub fn is_session_url(value: &str) -> bool {
    let rest = if let Some(rest) = value.strip_prefix("https://") {
        rest
    } else if let Some(rest) = value.strip_prefix("http://") {
        rest
    } else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let markdown_safe = rest
        .chars()
        .all(|c| !is_js_whitespace(c) && !matches!(c, '(' | ')' | '<' | '>' | '"' | '\'' | '`'));
    markdown_safe && url::Url::parse(value).is_ok()
}

#[must_use]
pub fn gif_alt_text(reviewer_name: &str) -> String {
    format!(
        "Animated ASCII factory with smoke puffing from its chimneys: {reviewer_name} is \
         reviewing this pull request"
    )
}

#[must_use]
pub fn supersedes_review_status(
    existing: Option<&ReviewStatusState>,
    next: &ReviewStatusState,
) -> bool {
    let Some(existing) = existing else {
        return true;
    };
    if existing.run != next.run {
        let existing_at = parse_js_date(&existing.requested_at);
        let next_at = parse_js_date(&next.requested_at);
        return match (next_at, existing_at) {
            (Some(next_at), Some(existing_at)) => {
                next_at > existing_at || (next_at == existing_at && next.run > existing.run)
            }
            _ => false,
        };
    }
    if next.generation != existing.generation {
        return next.generation > existing.generation;
    }
    if next.attempt != existing.attempt {
        return next.attempt > existing.attempt;
    }
    next.phase.rank() > existing.phase.rank()
}

#[must_use]
pub fn render_review_status_comment(view: &ReviewStatusView) -> String {
    let mut body = format!(
        "{REVIEW_STATUS_COMMENT_MARKER}\n{}\n> [!{}]\n",
        state_line(&view.state),
        alert_type(view)
    );
    for line in status_lines(view) {
        body.push('>');
        if !line.is_empty() {
            body.push(' ');
            body.push_str(&line);
        }
        body.push('\n');
    }
    body
}
