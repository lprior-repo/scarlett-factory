//! Decision-attention item projection for persisted `failed` and `proposed` decisions.
//!
//! Pure port of the shipped Factory's item construction:
//! - `routes/attention-providers.js`: `DecisionAttentionProvider.page` (entry and item shape,
//!   view and search filtering), `failedDecisionAttentionSpec`, `attentionTarget`, `matchesView`,
//!   `factoryDecisionType`.
//! - `routes/attention-proposed.js`: `proposedDecisionAttentionSpec` and `proposedAction`.
//! - `rules/decision-applicability.js`: `decisionRetryable`.
//! - `rules/dispatch-errors.js`: the pinned `FAILURE_METADATA` label/retry snapshot below.
//! - `storage/domains/work-items/base.js`: attention identity and `factoryAttentionKey`.
//! - `boards/semantics.js`: `boardForWorkItem` (`item.board ?? "work"`).
//! - `routes/contracts.js`: `attentionQuerySchema.search` (JS `trim`, `toLowerCase`, `slice(0, 200)`).
//!
//! Out of scope: SQL, routes, paging, the scan budget, `markAllRead`, `counts`, `latest`, and the
//! overtaken computation. The caller supplies the decision, the linked work item (only when
//! `workItemId` is truthy and the item was found), the receipt for its user, and `overtaken`.
//!
//! Text is UTF-16 (`Text`) so `slice`, `includes`, and unpaired surrogates behave as in
//! JavaScript. `Option` models `null` or `undefined`; JSON output omits `undefined` fields.

#![forbid(unsafe_code)]

use super::factory_attention_cursor::{DATE_LIMIT_MS, iso_millis};

/// A JavaScript string as UTF-16 code units.
pub type Text = Vec<u16>;

const TYPE_SLICE: usize = 64;
const ACTION_SLICE: usize = 64;
const DETAIL_SLICE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AutomationFailed,
    AutomationProposed,
}

impl Kind {
    /// The decision status this kind lists (`failedDecisionAttentionSpec.status`, `proposed`).
    pub fn status(self) -> &'static str {
        match self {
            Self::AutomationFailed => "failed",
            Self::AutomationProposed => "proposed",
        }
    }

    fn wire(self) -> &'static str {
        match self {
            Self::AutomationFailed => "automation-failed",
            Self::AutomationProposed => "automation-proposed",
        }
    }
}

/// `attentionQuerySchema.view`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Open,
    Unread,
    Archived,
}

/// The receipt for this decision's identity and the caller's user. `None` in `Input` means no
/// receipt (unread). `archived` is `receipt.state === "archived"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub archived: bool,
}

/// `decision.failureCode`: a property that can be missing (a `TypeError` in the original, since
/// `FAILURE_METADATA[undefined].canRetry` throws), `null`, or a code string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureCodeField<'a> {
    #[cfg(test)]
    Missing,
    Null,
    Code(&'a str),
}

impl<'a> FailureCodeField<'a> {
    /// Converts PostgreSQL `failure_code` through installed `isStoredFactoryDispatchFailureCode`.
    /// Retired known codes remain valid; null or invalid values are persisted as `null`.
    pub fn from_stored(code: Option<&'a str>) -> Self {
        match code {
            Some(code) if failure_metadata(code).is_some() => Self::Code(code),
            _ => Self::Null,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session<'a> {
    pub session_id: &'a str,
    pub thread_id: &'a str,
}

/// The linked work item fields the projection reads. `title`, `board`: `None` is `null` or
/// missing. `sessions`: role to session, in the record's key order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedItem<'a> {
    pub id: &'a str,
    pub title: Option<&'a str>,
    pub board: Option<&'a str>,
    pub sessions: Vec<(&'a str, Session<'a>)>,
}

/// The persisted decision row. `payload_*` is `decision.decision.{type,stage,role}` when that
/// property is a string; `None` otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision<'a> {
    pub id: &'a str,
    pub status: &'a str,
    /// `None` and `Some("")` are both falsy in the original: no linked item is read.
    pub work_item_id: Option<&'a str>,
    pub payload_type: Option<&'a str>,
    pub payload_stage: Option<&'a str>,
    pub payload_role: Option<&'a str>,
    pub failure_code: FailureCodeField<'a>,
    pub failure_occurrence: i64,
    pub last_error: Option<&'a str>,
    pub completed_at_ms: Option<i64>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input<'a> {
    pub kind: Kind,
    pub factory_project_id: &'a str,
    pub decision: Decision<'a>,
    /// Set only when the caller found the linked item.
    pub linked: Option<LinkedItem<'a>>,
    pub receipt: Option<Receipt>,
    pub overtaken: bool,
}

/// `query.search` after JavaScript trim/lowercase/UTF-16 slicing; `None` for absent or empty search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query<'a> {
    pub view: View,
    pub search: Option<&'a [u16]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A linked item with no `title` was searched: `item.title.toLowerCase()` throws.
    MissingTitle,
    #[cfg(test)]
    /// The failed spec reads `FAILURE_METADATA[failureCode]` and `failureCode` is missing.
    MissingFailureCode,
    /// `FAILURE_METADATA[code]` is absent, so `.canRetry` throws.
    UnknownFailureCode(String),
    /// The instant is outside `Date`'s range, so `toISOString` throws.
    DateOutOfRange(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    pub occurred_at_ms: i64,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Rules,
    Thread {
        session_id: String,
        thread_id: String,
    },
    WorkItem {
        work_item_id: String,
        board: String,
    },
}

/// The failed spec's `extra`: `failureCode` (`None` is `null`) and `canRetry` (`None` is
/// `undefined`, which the original omits from JSON).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub failure_code: Option<String>,
    pub can_retry: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub key: String,
    pub kind: Kind,
    pub decision_id: String,
    pub occurrence: i64,
    pub work_item_id: Option<String>,
    pub title: Option<Text>,
    pub detail: Option<Text>,
    pub decision_type: Text,
    pub failure: Option<Failure>,
    pub occurred_at: String,
    pub read: bool,
    pub archived: bool,
    pub target: Target,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Projection {
    /// `resumeCursor`: the stream position after this entry.
    pub resume: Position,
    pub item: Item,
}

/// `toLowerCase` on UTF-16 units. Valid runs use `str::to_lowercase`, which applies the final
/// sigma rule as JavaScript does; unpaired surrogates pass through unchanged.
fn js_lowercase_units(units: &[u16]) -> Text {
    let mut out = Vec::with_capacity(units.len());
    let mut run = String::new();
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(c) => run.push(c),
            Err(lone) => {
                out.extend(run.to_lowercase().encode_utf16());
                run.clear();
                out.push(lone.unpaired_surrogate());
            }
        }
    }
    out.extend(run.to_lowercase().encode_utf16());
    out
}

fn text(value: &str) -> Text {
    value.encode_utf16().collect()
}

fn text_slice(value: &str, limit: usize) -> Text {
    value.encode_utf16().take(limit).collect()
}

/// `String.prototype.includes`. The needle is non-empty at every call site (the search is
/// falsy-filtered first); an empty needle matches, as in JavaScript.
fn includes(haystack: &[u16], needle: &[u16]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// `factoryDecisionType`: the payload type sliced to 64 units, or `"unknown"`.
fn decision_type(decision: &Decision<'_>) -> Text {
    match decision.payload_type {
        Some(value) => text_slice(value, TYPE_SLICE),
        None => text("unknown"),
    }
}

/// `proposedAction`.
fn proposed_action(decision: &Decision<'_>) -> Text {
    if decision.payload_type == Some("transition")
        && let Some(stage) = decision.payload_stage
    {
        let mut out = text("move to ");
        out.extend(text_slice(stage, ACTION_SLICE));
        return out;
    }
    let mut out = text("run ");
    match decision.payload_role {
        Some(role) => out.extend(text_slice(role, ACTION_SLICE)),
        None => out.extend(text("automation")),
    }
    out
}

fn proposed_detail(decision: &Decision<'_>) -> Text {
    let mut out = text("Waiting for approval to ");
    out.extend(proposed_action(decision));
    out
}

fn matches_view(view: View, receipt: Option<Receipt>) -> bool {
    match view {
        View::Archived => receipt.is_some_and(|r| r.archived),
        View::Unread => receipt.is_none(),
        View::Open => !receipt.is_some_and(|r| r.archived),
    }
}

/// The `title`/`matches` checks of both specs; they read only the linked title.
fn title_matches(linked: Option<&LinkedItem<'_>>, search: &[u16]) -> Result<bool, Error> {
    match linked {
        None => Ok(false),
        Some(item) => {
            let title = item.title.ok_or(Error::MissingTitle)?;
            Ok(includes(&js_lowercase_units(&text(title)), search))
        }
    }
}

fn matches_search(
    kind: Kind,
    decision: &Decision<'_>,
    linked: Option<&LinkedItem<'_>>,
    search: &[u16],
) -> Result<bool, Error> {
    if title_matches(linked, search)? {
        return Ok(true);
    }
    let lowered_type = js_lowercase_units(&decision_type(decision));
    match kind {
        Kind::AutomationFailed => {
            if let Some(last_error) = decision.last_error
                && includes(&js_lowercase_units(&text(last_error)), search)
            {
                return Ok(true);
            }
        }
        Kind::AutomationProposed => {
            if includes(&js_lowercase_units(&proposed_action(decision)), search) {
                return Ok(true);
            }
        }
    }
    Ok(includes(&lowered_type, search))
}

/// `FAILURE_METADATA` label and `canRetry` as the failed spec reads them.
struct FailureMeta {
    /// `None` for an inherited key, whose `label` is `undefined`.
    label: Option<Text>,
    /// `None` for an inherited key, whose `canRetry` is `undefined`.
    can_retry: Option<bool>,
}

fn failure_meta(field: FailureCodeField<'_>) -> Result<FailureMeta, Error> {
    let code = match field {
        #[cfg(test)]
        FailureCodeField::Missing => return Err(Error::MissingFailureCode),
        FailureCodeField::Null => "unknown",
        FailureCodeField::Code(code) => code,
    };
    if inherited_key(code) {
        return Ok(FailureMeta {
            label: None,
            can_retry: None,
        });
    }
    match failure_metadata(code) {
        Some((label, can_retry)) => Ok(FailureMeta {
            label: Some(text(label)),
            can_retry: Some(can_retry),
        }),
        None => Err(Error::UnknownFailureCode(code.to_owned())),
    }
}

/// Snapshot of `dist/rules/dispatch-errors.js` FAILURE_METADATA.
fn failure_metadata(code: &str) -> Option<(&'static str, bool)> {
    Some(match code {
        "session_unavailable" => ("Factory session unavailable", true),
        "source_control_missing" => ("Source-control connection unavailable", true),
        "source_repository_missing" => ("Source repository unavailable", true),
        "source_repository_ambiguous" => ("Work item repository unresolved", true),
        "unsupported_provider_item" => ("Unsupported provider work item", false),
        "notification_delivery_failed" => ("Factory message delivery failed", true),
        "run_terminal_event_missing" => ("Agent run terminal event was not observed", false),
        "run_incomplete" => ("Agent run ended before completing the working phase", true),
        "skill_delivery_ambiguous" => ("Factory skill delivery could not be confirmed", false),
        "run_overdue" => ("Agent run is overdue", false),
        "plan_approval_limit" => (
            "Agent kept resubmitting its plan past the approval limit",
            false,
        ),
        "repository_git_missing" => ("Git is unavailable in the workspace", false),
        "repository_sandbox_unresponsive" => ("Workspace sandbox stopped responding", true),
        "repository_egress_blocked" => ("Repository network access is blocked", false),
        "repository_clone_failed" => ("Repository clone failed", true),
        "repository_pull_failed" => ("Repository update failed", true),
        "repository_push_failed" => ("Repository push failed", true),
        "repository_commit_failed" => ("Repository commit failed", true),
        "repository_cli_missing" => ("GitHub CLI is unavailable in the workspace", false),
        "repository_pr_failed" => ("Pull request creation failed", true),
        "run_configuration_invalid" => ("Run configuration rejected by provider", false),
        "run_credentials_unavailable" => ("Model credentials unavailable for the run", true),
        "run_user_unauthenticated" => ("Run started without an authenticated user", false),
        "factory_org_key_missing" => (
            "Add an organization model key to run this automatically",
            true,
        ),
        "run_failed" => ("Agent run ended in error", true),
        "unknown" => ("Factory automation failed", true),
        "plan_awaiting_approval" => ("Plan waiting for review", false),
        "run_awaiting_input" => ("Agent is waiting for an answer", false),
        _ => return None,
    })
}

fn inherited_key(code: &str) -> bool {
    matches!(
        code,
        "constructor"
            | "__proto__"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toString"
            | "valueOf"
            | "toLocaleString"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

/// `decisionRetryable(record, overtaken)`: `status === "failed" && !overtaken && canRetry`.
/// The value is `None` when `canRetry` is `undefined`.
fn decision_retryable(
    decision: &Decision<'_>,
    overtaken: bool,
    can_retry: Option<bool>,
) -> Option<bool> {
    if decision.status != "failed" || overtaken {
        return Some(false);
    }
    can_retry
}

fn board_of(item: &LinkedItem<'_>) -> String {
    item.board.unwrap_or("work").to_owned()
}

/// `attentionTarget(decision, item)`.
fn target_of(decision: &Decision<'_>, linked: Option<&LinkedItem<'_>>) -> Target {
    let Some(item) = linked else {
        return Target::Rules;
    };
    let session = decision
        .payload_role
        .filter(|role| !role.is_empty())
        .and_then(|role| item.sessions.iter().find(|(key, _)| *key == role))
        .map(|(_, session)| *session);
    match session {
        Some(session) => Target::Thread {
            session_id: session.session_id.to_owned(),
            thread_id: session.thread_id.to_owned(),
        },
        None => Target::WorkItem {
            work_item_id: item.id.to_owned(),
            board: board_of(item),
        },
    }
}

/// `project(input, query)`: one decision's entry, or `None` when the view or search excludes it.
///
/// Order follows `DecisionAttentionProvider.page`: view, then search, then item construction.
/// A failed decision's metadata errors surface only for decisions that reach construction.
pub fn project(input: &Input<'_>, query: &Query<'_>) -> Result<Option<Projection>, Error> {
    let decision = &input.decision;
    if !matches_view(query.view, input.receipt) {
        return Ok(None);
    }
    let linked = match decision.work_item_id {
        Some(id) if !id.is_empty() => input.linked.as_ref(),
        _ => None,
    };
    if let Some(search) = &query.search
        && !matches_search(input.kind, decision, linked, search)?
    {
        return Ok(None);
    }

    let occurred_ms = match input.kind {
        Kind::AutomationProposed => decision.updated_at_ms,
        Kind::AutomationFailed => decision.completed_at_ms.unwrap_or(decision.updated_at_ms),
    };
    let occurred_at = iso_from_millis(occurred_ms)?;

    let (title, detail, failure, occurrence) = match input.kind {
        Kind::AutomationProposed => {
            let title = match linked.and_then(|item| item.title) {
                Some(title) => text(title),
                None => {
                    let mut out = text("Waiting for approval to ");
                    out.extend(proposed_action(decision));
                    out
                }
            };
            (Some(title), Some(proposed_detail(decision)), None, 0)
        }
        Kind::AutomationFailed => {
            let meta = failure_meta(decision.failure_code)?;
            let title = match linked.and_then(|item| item.title) {
                Some(title) => Some(text(title)),
                None => meta.label.clone(),
            };
            let detail = match decision.last_error {
                Some(last_error) => Some(text_slice(last_error, DETAIL_SLICE)),
                None => meta.label,
            };
            let failure_code = match decision.failure_code {
                FailureCodeField::Code(code) => Some(code.to_owned()),
                _ => None,
            };
            let can_retry = decision_retryable(decision, input.overtaken, meta.can_retry);
            (
                title,
                detail,
                Some(Failure {
                    failure_code,
                    can_retry,
                }),
                decision.failure_occurrence,
            )
        }
    };

    let factory_key = format!(
        "factory:{}:attention:{}:{}:{}",
        input.factory_project_id,
        input.kind.wire(),
        decision.id,
        occurrence
    );
    Ok(Some(Projection {
        resume: Position {
            occurred_at_ms: occurred_ms,
            id: decision.id.to_owned(),
        },
        item: Item {
            key: factory_key,
            kind: input.kind,
            decision_id: decision.id.to_owned(),
            occurrence,
            work_item_id: decision.work_item_id.map(str::to_owned),
            title,
            detail,
            decision_type: decision_type(decision),
            failure,
            occurred_at,
            read: input.receipt.is_some(),
            archived: input.receipt.is_some_and(|r| r.archived),
            target: target_of(decision, linked),
        },
    }))
}

/// `Date.prototype.toISOString` for an in-range instant, including the expanded year form.
pub fn iso_from_millis(ms: i64) -> Result<String, Error> {
    if ms.unsigned_abs() > DATE_LIMIT_MS as u64 {
        return Err(Error::DateOutOfRange(ms));
    }
    Ok(iso_millis(ms))
}

impl Item {
    /// `JSON.stringify` of the wire item, with keys in the original's insertion order.
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(256);
        out.push('{');
        push_key(&mut out, "key", true);
        push_str(&mut out, &self.key);
        push_key(&mut out, "kind", false);
        push_str(&mut out, self.kind.wire());
        push_key(&mut out, "decisionId", false);
        push_str(&mut out, &self.decision_id);
        push_key(&mut out, "occurrence", false);
        out.push_str(&self.occurrence.to_string());
        push_key(&mut out, "workItemId", false);
        push_opt_str(&mut out, self.work_item_id.as_deref());
        if let Some(title) = &self.title {
            push_key(&mut out, "title", false);
            push_units(&mut out, title);
        }
        if let Some(detail) = &self.detail {
            push_key(&mut out, "detail", false);
            push_units(&mut out, detail);
        }
        push_key(&mut out, "decisionType", false);
        push_units(&mut out, &self.decision_type);
        if let Some(failure) = &self.failure {
            push_key(&mut out, "failureCode", false);
            push_opt_str(&mut out, failure.failure_code.as_deref());
            if let Some(can_retry) = failure.can_retry {
                push_key(&mut out, "canRetry", false);
                out.push_str(if can_retry { "true" } else { "false" });
            }
        }
        push_key(&mut out, "occurredAt", false);
        push_str(&mut out, &self.occurred_at);
        push_key(&mut out, "read", false);
        out.push_str(if self.read { "true" } else { "false" });
        push_key(&mut out, "archived", false);
        out.push_str(if self.archived { "true" } else { "false" });
        push_key(&mut out, "target", false);
        push_target(&mut out, &self.target);
        out.push('}');
        out
    }
}

fn push_target(out: &mut String, target: &Target) {
    match target {
        Target::Rules => out.push_str("{\"kind\":\"rules\"}"),
        Target::Thread {
            session_id,
            thread_id,
        } => {
            out.push_str("{\"kind\":\"thread\"");
            push_key(out, "sessionId", false);
            push_str(out, session_id);
            push_key(out, "threadId", false);
            push_str(out, thread_id);
            out.push('}');
        }
        Target::WorkItem {
            work_item_id,
            board,
        } => {
            out.push_str("{\"kind\":\"work-item\"");
            push_key(out, "workItemId", false);
            push_str(out, work_item_id);
            push_key(out, "board", false);
            push_str(out, board);
            out.push('}');
        }
    }
}

fn push_key(out: &mut String, key: &str, first: bool) {
    if !first {
        out.push(',');
    }
    push_str(out, key);
    out.push(':');
}

fn push_opt_str(out: &mut String, value: Option<&str>) {
    match value {
        Some(value) => push_str(out, value),
        None => out.push_str("null"),
    }
}

fn push_str(out: &mut String, value: &str) {
    push_units(out, &value.encode_utf16().collect::<Vec<u16>>());
}

/// `JSON.stringify` string body: escapes `"`, `\`, and controls below U+0020 (lowercase hex for
/// `\u00XX`), and writes each unpaired surrogate as `\uXXXX`.
fn push_units(out: &mut String, units: &[u16]) {
    out.push('"');
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok('"') => out.push_str("\\\""),
            Ok('\\') => out.push_str("\\\\"),
            Ok('\u{8}') => out.push_str("\\b"),
            Ok('\u{c}') => out.push_str("\\f"),
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c) if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            Ok(c) => out.push(c),
            Err(lone) => out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate())),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision<'a>(overrides: impl FnOnce(&mut Decision<'a>)) -> Decision<'a> {
        let mut d = Decision {
            id: "d1",
            status: "failed",
            work_item_id: None,
            payload_type: Some("invokeSkill"),
            payload_stage: None,
            payload_role: Some("builder"),
            failure_code: FailureCodeField::Code("run_failed"),
            failure_occurrence: 2,
            last_error: Some("boom"),
            completed_at_ms: None,
            updated_at_ms: 1_000,
        };
        overrides(&mut d);
        d
    }

    fn input<'a>(decision: Decision<'a>) -> Input<'a> {
        Input {
            kind: Kind::AutomationFailed,
            factory_project_id: "p1",
            decision,
            linked: None,
            receipt: None,
            overtaken: false,
        }
    }

    fn open() -> Query<'static> {
        Query {
            view: View::Open,
            search: None,
        }
    }

    fn one(input: &Input<'_>, query: &Query<'_>) -> Projection {
        project(input, query)
            .ok()
            .flatten()
            .unwrap_or_else(|| Projection {
                resume: Position {
                    occurred_at_ms: i64::MIN,
                    id: String::new(),
                },
                item: Item {
                    key: String::new(),
                    kind: Kind::AutomationFailed,
                    decision_id: String::new(),
                    occurrence: 0,
                    work_item_id: None,
                    title: None,
                    detail: None,
                    decision_type: Vec::new(),
                    failure: None,
                    occurred_at: String::new(),
                    read: false,
                    archived: false,
                    target: Target::Rules,
                },
            })
    }

    #[test]
    fn stored_failure_code_filter_preserves_retired_codes_and_nulls_unknown_values() {
        assert_eq!(FailureCodeField::from_stored(None), FailureCodeField::Null);
        assert_eq!(
            FailureCodeField::from_stored(Some("plan_awaiting_approval")),
            FailureCodeField::Code("plan_awaiting_approval")
        );
        assert_eq!(
            FailureCodeField::from_stored(Some("not_a_stored_code")),
            FailureCodeField::Null
        );
    }

    #[test]
    fn proposed_timestamp_uses_updated_at_even_with_completed_at() {
        let mut i = input(decision(|d| {
            d.status = "proposed";
            d.completed_at_ms = Some(2_000);
            d.updated_at_ms = 1_000;
        }));
        i.kind = Kind::AutomationProposed;
        let projection = one(&i, &open());
        assert_eq!(projection.resume.occurred_at_ms, 1_000);
        assert_eq!(projection.item.occurred_at, "1970-01-01T00:00:01.000Z");
    }

    #[test]
    fn failure_wire_label_matches_metadata_snapshot() {
        let i = input(decision(|d| {
            d.failure_code = FailureCodeField::Code("session_unavailable");
            d.last_error = None;
        }));
        let json = one(&i, &open()).item.to_json();
        assert!(json.contains("\"title\":\"Factory session unavailable\""));
        assert!(json.contains("\"detail\":\"Factory session unavailable\""));
    }
    #[test]
    fn lone_surrogate_detail_is_escaped_as_javascript_does() {
        let long = format!("{}\u{1F600}", "a".repeat(511));
        let d = decision(|d| d.last_error = Some(long.as_str()));
        let projection = one(&input(d), &open());
        let json = projection.item.to_json();
        assert!(json.contains("\"detail\":\"") && json.contains("\\ud83d\""));
    }

    #[test]
    fn final_sigma_lowercases_at_word_end() {
        assert_eq!(js_lowercase_units(&text("ΑΣ")), text("ας"));
    }

    #[test]
    fn expanded_years_format_as_iso() {
        assert_eq!(
            iso_from_millis(-62_167_219_200_000).ok().as_deref(),
            Some("0000-01-01T00:00:00.000Z")
        );
        assert_eq!(
            iso_from_millis(-62_198_755_200_000).ok().as_deref(),
            Some("-000001-01-01T00:00:00.000Z")
        );
        assert_eq!(
            iso_from_millis(DATE_LIMIT_MS + 1),
            Err(Error::DateOutOfRange(DATE_LIMIT_MS + 1))
        );
    }

    #[test]
    fn overtaken_failed_decision_is_not_retryable() {
        let mut i = input(decision(|_| {}));
        i.overtaken = true;
        assert_eq!(
            one(&i, &open()).item.failure.and_then(|f| f.can_retry),
            Some(false)
        );
    }

    #[test]
    fn missing_failure_code_is_an_error() {
        let i = input(decision(|d| d.failure_code = FailureCodeField::Missing));
        assert_eq!(project(&i, &open()), Err(Error::MissingFailureCode));
    }

    #[test]
    fn unknown_failure_code_is_an_error_and_inherited_key_omits_fields() {
        let unknown = input(decision(|d| {
            d.failure_code = FailureCodeField::Code("nope")
        }));
        assert_eq!(
            project(&unknown, &open()),
            Err(Error::UnknownFailureCode("nope".into()))
        );
        let inherited = input(decision(|d| {
            d.failure_code = FailureCodeField::Code("constructor");
            d.last_error = None;
        }));
        let json = one(&inherited, &open()).item.to_json();
        assert!(
            !json.contains("\"detail\"")
                && !json.contains("\"canRetry\"")
                && !json.contains("\"title\"")
        );
    }

    #[test]
    fn unlinked_failed_decision_targets_rules_and_uses_label_fallback() {
        let i = input(decision(|d| {
            d.failure_code = FailureCodeField::Null;
            d.last_error = None;
        }));
        let item = one(&i, &open()).item;
        assert_eq!(item.target, Target::Rules);
        assert_eq!(item.title, Some(text("Factory automation failed")));
        assert_eq!(
            item.failure,
            Some(Failure {
                failure_code: None,
                can_retry: Some(true)
            })
        );
    }
}
