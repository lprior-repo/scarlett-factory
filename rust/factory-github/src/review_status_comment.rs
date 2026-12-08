//! Factory's pull-request review status comment
//! (`integrations/github/review-status-comment.js`).
//!
//! The one status comment Factory keeps on a pull request while it reviews it. The comment
//! carries its own state in a hidden line; that state orders writes so a newer review run takes
//! the comment over and a late write never rewinds it. This module ports the pure exports: the
//! hidden-state reader ([`parse_review_status_state`]), the comment body renderer
//! ([`render_review_status_comment`]), the supersession ordering ([`supersedes_review_status`]),
//! the session-url predicate ([`is_session_url`]) and the animation alt text ([`gif_alt_text`]).
//! `publishReviewStatus` (the GitHub write ordering and calls) stays adapter-owned and is not
//! ported here.
//!
//! # Reuse, not re-port
//!
//! - `formatDuration` is the already-ported
//!   [`mastra_contracts::github_review_duration::format_duration`] and is re-exported.
//! - Date parsing reuses [`factory_decisions::js_date::parse_js_date`], the V8 `Date.parse`
//!   port (`factory-gitlab` reuses it the same way).
//!
//! # Date parsing coverage
//!
//! [`is_timestamp`] only needs the valid-versus-`NaN` distinction, so it is exactly
//! `parse_js_date(value).is_some()`. Residual differences from the original `Date.parse`:
//!
//! - The `js_date` corpus was validated against node 20; node-24-only `Date.parse` changes are
//!   not represented. The captured fixtures use plain `Z`-suffixed ISO instants, which node 20,
//!   node 24 and `parse_js_date` all parse identically.
//! - V8's no-offset legacy branch depends on the process zone. The fixtures use `Z`-suffixed
//!   instants, so that branch is never hit and the result is zone-independent.
//!
//! # JavaScript semantics kept exact
//!
//! - `SAFE_TOKEN` / `COMMIT_SHA` / `REPOSITORY_SLUG` are ASCII, so byte length equals code-unit
//!   count and Rust's byte-ordered `String` comparison equals JS string `<`/`>`.
//! - `inlineCode` truncates by UTF-16 code units. If it splits a surrogate pair, Rust
//!   emits U+FFFD for the unpaired unit, rather than placing ill-formed UTF-8 in the body.
//! - `isPhase` is membership in the six lifecycle phases. The original `value in PHASE_RANK`
//!   would also admit `Object.prototype` names such as `toString`, but those break `PHASE_RANK`
//!   rank lookups and the `statusLines` switch, so the six-phase domain is the intended set.
//! - The state is serialized in the reporter's canonical field order. Counts in the
//!   supported review domain are small integers.

use factory_decisions::js_date::parse_js_date;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::js::{is_js_whitespace, js_trim};

/// The already-ported `formatDuration` (`mastra-contracts`); re-exported, not re-ported.
pub use mastra_contracts::github_review_duration::format_duration;

/// The hidden marker that identifies Factory's review status comment on a pull request.
pub const REVIEW_STATUS_COMMENT_MARKER: &str = "<!-- mastra-factory-review-status -->";

/// Hidden state line: `STATE_PREFIX` + `JSON.stringify(state)` + `STATE_SUFFIX`.
const STATE_PREFIX: &str = "<!-- mastra-factory-review-status:state ";
const STATE_SUFFIX: &str = " -->";
/// Display width of the reviewing animation; GitHub keeps the aspect ratio when only width is set.
const ANIMATION_WIDTH: u32 = 360;
/// `inlineCode` default maximum (UTF-16 code units) before truncating with an ellipsis.
const INLINE_CODE_MAX: usize = 300;
/// Footer part separator: ` · ` (U+00B7).
const FOOTER_SEPARATOR: &str = " \u{00B7} ";

/// The review lifecycle phase recorded in the hidden state line.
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
    /// The supersession rank from `PHASE_RANK`; the terminal phases share rank 3.
    fn rank(self) -> u8 {
        match self {
            Self::Queued => 0,
            Self::Reviewing => 1,
            Self::Retrying => 2,
            Self::Completed | Self::Failed | Self::Cancelled => 3,
        }
    }
}

/// What the hidden state line records; everything else in the comment derives from it.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatusState {
    /// The review run (the dispatcher decision that started it); retries keep it.
    pub run: String,
    /// When the run was requested; orders runs against each other.
    pub requested_at: String,
    /// The dispatcher delivery generation; grows on every retry, manual ones included.
    pub generation: u64,
    /// The dispatcher attempt, shown to readers. A manual retry restarts it.
    pub attempt: u64,
    pub phase: ReviewStatusPhase,
    /// When the agent was handed the review; absent until the run starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The pull request head when the run started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The Factory UI link to the session running the review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// What a finished run recorded; only present fields render.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatusStats {
    /// `approve` or `request changes`.
    #[serde(default)]
    pub verdict: Option<String>,
    /// The commit the recorded verdict covers.
    #[serde(default)]
    pub reviewed_head_sha: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<f64>,
}

/// The whole view a status comment is rendered from.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStatusView {
    pub state: ReviewStatusState,
    #[serde(default)]
    pub stats: Option<ReviewStatusStats>,
    /// Why the run failed or will retry; already sanitized by the dispatcher.
    #[serde(default)]
    pub reason: Option<String>,
    pub reviewer_name: String,
    /// `owner/name` of the pull request's repository, used to link the commit in the footer.
    #[serde(default)]
    pub repository: Option<String>,
    /// The animation shown while reviewing; also the fallback for readers without a theme preference.
    pub gif_url: String,
    /// The same animation drawn for GitHub's dark theme, swapped in with `prefers-color-scheme`.
    #[serde(default)]
    pub gif_dark_url: Option<String>,
}

/// `SAFE_TOKEN`: `[A-Za-z0-9:._-]{1,200}`. The class is ASCII, so byte length equals code-unit count.
fn is_safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-'))
}

/// `COMMIT_SHA`: 40 or 64 lowercase hex digits.
fn is_commit_sha(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64)
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

/// `isTimestamp`: a `SAFE_TOKEN` that `Date.parse` accepts (not `NaN`).
fn is_timestamp(value: &str) -> bool {
    is_safe_token(value) && parse_js_date(value).is_some()
}

/// `isCount`: a JSON number that is an integer `>= 0`, returned as the integer it holds.
fn as_count(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    if number.fract() == 0.0 && number >= 0.0 {
        Some(number as u64)
    } else {
        None
    }
}

/// `isPhase`: membership in the six lifecycle phases (see the module note on `value in PHASE_RANK`).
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

/// `REPOSITORY_SLUG`: `^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$` (exactly one slash).
fn is_repository_slug(repository: &str) -> bool {
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    let segment = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    segment(owner) && segment(name)
}

/// `sha.slice(0, 7)`. Call sites only pass validated hex SHAs, so chars equal code units.
fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// `text.replace(/[\r\n\t]+/g, " ").replace(/`/g, "'").trim()`, then the ellipsis truncation.
/// The length test and truncation are by UTF-16 code units, as `String.prototype.length`/`slice` are.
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

/// `state.startedAt.replace(/\.\d+Z$/, "Z")`: strip a trailing milliseconds segment.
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

/// `line.charAt(0).toUpperCase() + line.slice(1)`. Footer lines start with ASCII in practice.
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

/// `value.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;")`.
/// The ampersand pass runs first, so the entities it introduces are not re-escaped.
fn html_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `` `shortSha(sha)` `` as a code span, linked to the commit when the repository is a valid slug.
fn commit_link(sha: &str, repository: Option<&str>) -> String {
    let code = format!("`{}`", short_sha(sha));
    match repository {
        Some(repository) if is_repository_slug(repository) => {
            format!("[{code}](https://github.com/{repository}/commit/{sha})")
        }
        _ => code,
    }
}

/// The hidden state line: `STATE_PREFIX` + `JSON.stringify(state)` + `STATE_SUFFIX`, rebuilt in the
/// original key order with integral counts rendered as `JSON.stringify` renders them.
fn state_line(state: &ReviewStatusState) -> String {
    let json = serde_json::to_string(state).unwrap_or_default();
    format!("{STATE_PREFIX}{json}{STATE_SUFFIX}")
}

/// The reviewing animation, matched to the reader's GitHub theme when a dark variant is configured.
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

/// The GitHub alert that colors each status.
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

/// The heading for a terminal phase; the verdict picks the completed wording.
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

/// The quiet line under the status: the commit and duration of a finished run, and the session link.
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

/// The status content for one lifecycle step, before it is wrapped in its alert.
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

/// Reads the hidden state line. Anything malformed reads as no state.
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
    // `if (!raw || typeof raw !== "object") return void 0;` — an array is a JS object, but the
    // field checks below reject it (and every non-object) because `run` is absent or not a
    // safe-token string.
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

/// An http(s) URL that is safe inside a markdown link target.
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

/// The animation's alt text.
#[must_use]
pub fn gif_alt_text(reviewer_name: &str) -> String {
    format!(
        "Animated ASCII factory with smoke puffing from its chimneys: {reviewer_name} is \
         reviewing this pull request"
    )
}

/// Whether `next` may overwrite a comment holding `existing`. A different run wins only when it
/// was requested later (ties broken by the lexicographically greater run). Within one run, steps
/// only move forward: a later delivery generation, a later attempt, or a later phase.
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
            // `NaN > x` and `NaN === x` are both false, so any unparsable instant drops the write.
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

/// The whole comment body for one lifecycle step: the hidden markers, then the status inside a
/// GitHub alert.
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
