//! Strict terminal classification of one bounded Responses receipt.
//!
//! Input is a [`OnceResponse`] from the existing bounded transport
//! ([`crate::turn::rig_http::once`]): exactly one POST, no redirect following, no
//! retry, body capped at `MAX_ONCE_BODY_BYTES`. This module is pure
//! classification for single-request queue consumers. It never issues I/O, never
//! mutates the receipt, and never mandates a retry. Retry policy belongs to
//! the consumer; outcome semantics live here.
//!
//! # Completed contract (strict, queue-only)
//!
//! `TerminalOutcome::Completed` requires every authoritative signal:
//!
//! 1. HTTP status exactly `200`. Other `2xx` codes are not documented
//!    terminal successes for this endpoint (`202` means accepted/queued):
//!    `Indeterminate::SuccessUnconfirmed`. `3xx` receipts are
//!    `Indeterminate::Redirect` (the bounded transport never follows).
//! 2. The body parses as a JSON object and is not a legacy fallback
//!    artifact (below). Nesting depth is bounded by serde_json's own
//!    default guard (128 levels; `de.rs` `remaining_depth`, no
//!    `unbounded_depth` feature in this graph): over-deep bodies fail the
//!    parse and classify as `PayloadUnparseable`. No redundant guard.
//! 3. An explicit string `status` field: absent is `MissingStatus`, a
//!    non-string is `MalformedStatus`. Lenient streaming defaults
//!    (status-absent-means-stop) do not apply here.
//! 4. `status` is exactly `"completed"` (case-sensitive). Other documented
//!    statuses are known failures; undocumented strings are
//!    `UnknownStatus`.
//! 5. No non-null `incomplete_details` (contradiction with `completed` →
//!    typed `Incomplete` failure) and no non-null `error` (→
//!    `ProviderError`).
//! 6. A non-empty string `id` (→ `MissingResponseId` otherwise).
//! 7. Every explicit output item status must be `completed`. The
//!    `output` array must be non-empty. Every message item states role
//!    `"assistant"` and an array `content`; every part is structurally
//!    terminal and supported (`output_text` with string text, `refusal`,
//!    raw strings, or untyped `text`/`refusal` fields); reasoning items are
//!    typed non-effect text; no item type is unsupported.
//! 8. Assistant text is non-empty after filtering empty parts.
//!
//! Priority within a scan, in document order: first structural defect >
//! refusal > calls > empty text > completed.
//!
//! # Legacy fallback artifacts
//!
//! - `reply_source.rs` falls back to `Value::String(from_utf8_lossy)` for
//!   non-2xx bodies that do not parse: a string body is
//!   `Indeterminate::LegacyFallbackBody`.
//! - `responses_stream.rs::finish` synthesizes exactly `{"output": []}`
//!   when no `response.completed` event arrives: that exact single-key
//!   shape is `Indeterminate::LegacyFallbackSynthetic`. Near-shapes
//!   (extra keys) are classified on their own signals.
//!
//! # Known terminal failure versus indeterminate receipt
//!
//! The HTTP status gates interpretation of the body. Only HTTP 200 can
//! establish completion or a tool request. Outside the 2xx/3xx ranges,
//! require a non-null error to identify a provider failure. A status
//! string alone on a gateway error cannot establish the outcome.
//!
//! Extracted provider fields are available to callers. Display and Debug
//! omit provider-controlled text, IDs, arguments and reasoning.
//!
//! # Source basis
//!
//! - rig-core 0.47.1 `src/providers/openai/responses_api/streaming.rs`:
//!   `finish_reason_of` (status taxonomy, :278), `provider_message`
//!   (`/error/code`, `/error/message`, :262), `arguments_of` (:204),
//!   `text_of` (refusal inclusion), `Kind` (:154).
//! - serde_json 1.0.157 `src/de.rs`: default `remaining_depth: 128`.
//! - `rust/factory-turn/src/reply_source.rs`, `responses_stream.rs`:
//!   legacy fallback sites. `responses_wire.rs`: ordered output-text
//!   precedent.

use std::fmt::{self, Display, Formatter};

use serde_json::Value;

use crate::turn::rig_http::once::OnceResponse;

/// The authoritative success status for a synchronous Responses completion.
const AUTHORITATIVE_SUCCESS_STATUS: u16 = 200;

/// Strict terminal classification of one bounded Responses receipt.
///
/// Every variant is terminal for this exchange; none implies a retry.
#[derive(Debug, PartialEq)]
pub enum TerminalOutcome {
    /// Authoritative success: `200` + explicit `completed` status +
    /// non-empty ordered assistant text, with no calls, refusals, errors,
    /// contradictions, or unsupported shapes.
    Completed(CompletedTerminal),
    /// Authoritative success that ended by requesting tool calls, preserved
    /// in provider document order. Not a text completion; the consumer
    /// must validate names, IDs, arguments and authorization before execution.
    ToolUse(ToolUseTerminal),
    /// A provider-stated terminal condition, redacted to extracted fields.
    KnownTerminalFailure(KnownTerminalFailure),
    /// The exchange ended without a provably known outcome.
    Indeterminate(Indeterminate),
}

impl Display for TerminalOutcome {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Completed(_) => formatter.write_str("completed"),
            Self::ToolUse(tool_use) => {
                write!(formatter, "tool use with {} call(s)", tool_use.calls.len())
            }
            Self::KnownTerminalFailure(failure) => write!(formatter, "{failure}"),
            Self::Indeterminate(indeterminate) => write!(formatter, "{indeterminate}"),
        }
    }
}

/// An authoritative completed text turn.
#[derive(PartialEq)]
pub struct CompletedTerminal {
    /// The provider-stated response id; required non-empty for this
    /// outcome (strict contract). Correlation only.
    pub response_id: String,
    /// Non-empty `"output_text"` parts in provider document order.
    pub text_parts: Vec<String>,
    /// `text_parts` concatenated in order; non-empty by construction.
    pub assembled_text: String,
    /// Typed non-effect reasoning text per reasoning item, in document
    /// order (summary when present, else raw content), joined per item.
    /// Never gates completion and never enters `assembled_text`.
    pub reasoning_summaries: Vec<String>,
}

impl CompletedTerminal {
    fn assemble(
        response_id: String,
        text_parts: Vec<String>,
        reasoning_summaries: Vec<String>,
    ) -> Self {
        let assembled_text = text_parts.join("");
        Self {
            response_id,
            text_parts,
            assembled_text,
            reasoning_summaries,
        }
    }
}

/// One provider-stated tool call, verbatim where stated.
#[derive(PartialEq)]
pub struct TerminalCall {
    /// The item `id`, when stated.
    pub item_id: Option<String>,
    /// The `call_id`, when stated.
    pub call_id: Option<String>,
    /// The tool `name`, when stated.
    pub name: Option<String>,
    /// `arguments` verbatim for a function call; `input` verbatim for a
    /// custom tool call. Rig-core `arguments_of` basis: empty strings and
    /// null state nothing; any other value is kept as its JSON text.
    /// Divergence: custom-tool `input` stays verbatim instead of
    /// rig-core's `{"input": ...}` replay wrapping.
    pub arguments: Option<String>,
}

/// An authoritative turn that ended by requesting tool calls.
#[derive(PartialEq)]
pub struct ToolUseTerminal {
    /// The provider-stated response id; required non-empty (strict
    /// contract), same gate as `CompletedTerminal`.
    pub response_id: String,
    /// Calls in provider document order.
    pub calls: Vec<TerminalCall>,
}

/// A provider-stated terminal condition, redacted to extracted fields.
#[derive(PartialEq)]
pub enum KnownTerminalFailure {
    /// `200` + explicit `completed` status carrying a non-null `error`
    /// field (contradiction; rig-core basis: a non-null `error` marks the
    /// response failed).
    ProviderError {
        code: Option<String>,
        message: Option<String>,
    },
    /// Body `status` is `failed` or `cancelled`, with the provider's own
    /// `error.code` / `error.message` when stated (rig-core
    /// `provider_message` basis).
    ProviderFailed {
        status: String,
        code: Option<String>,
        message: Option<String>,
    },
    /// Body `status` is `incomplete`, typed by `incomplete_details.reason`;
    /// also produced for a `completed` status contradicting itself with
    /// non-null `incomplete_details`.
    Incomplete { reason: IncompleteReason },
    /// Body `status` ended while the response was still `queued` or
    /// `in_progress` (rig-core treats this as a failed turn).
    EndedWhile { status: String },
    /// Body `status` is present, a string, but not a documented terminal
    /// status (exact match, case-sensitive).
    UnknownStatus { status: String },
    /// A message item stated a non-empty refusal. Refusal is the
    /// assistant's message for that turn (rig-core basis), so it is known
    /// and terminal, never a text completion. A part stating both text and
    /// refusal resolves here: refusal wins.
    Refusal { refusals: Vec<String> },
    /// A non-2xx receipt whose body carried a non-null `error` field;
    /// extracted fields only when the error states a structured object.
    HttpError {
        status: u16,
        code: Option<String>,
        message: Option<String>,
    },
}

impl Display for KnownTerminalFailure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderError { .. } => formatter.write_str("provider error"),
            Self::ProviderFailed { .. } => formatter.write_str("response failed or cancelled"),
            Self::Incomplete { reason } => write!(formatter, "incomplete: {reason}"),
            Self::EndedWhile { .. } => formatter.write_str("response still pending"),
            Self::UnknownStatus { .. } => formatter.write_str("unknown response status"),
            Self::Refusal { .. } => formatter.write_str("assistant refusal"),
            Self::HttpError { status, .. } => write!(formatter, "http {status}"),
        }
    }
}

#[derive(PartialEq)]
pub enum IncompleteReason {
    MaxOutputTokens,
    ContentFilter,
    /// Any other provider-stated reason, verbatim (bounded in Display).
    Other(String),
    /// `incomplete` stated without a usable reason.
    Unstated,
}

impl Display for IncompleteReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaxOutputTokens => formatter.write_str("max_output_tokens"),
            Self::ContentFilter => formatter.write_str("content_filter"),
            Self::Other(_) => formatter.write_str("other provider reason"),
            Self::Unstated => formatter.write_str("incomplete without a provider reason"),
        }
    }
}

/// The exchange ended without a provably known outcome.
#[derive(PartialEq)]
pub enum Indeterminate {
    /// The body did not parse as JSON: malformed, truncated, or nested
    /// past serde_json's default depth guard. Never a known terminal
    /// failure.
    PayloadUnparseable,
    /// The body parsed but is not a JSON object.
    PayloadNotObject,
    /// The body is the legacy lossy-string fallback (`reply_source.rs`).
    LegacyFallbackBody,
    /// The body is the legacy synthetic `{"output": []}` exact shape
    /// (`responses_stream.rs::finish`).
    LegacyFallbackSynthetic,
    /// No explicit string `status` field: the strict contract requires
    /// one. Lenient status-absent-means-stop does not apply.
    MissingStatus,
    /// `status` is present but not a string.
    MalformedStatus,
    /// No non-empty string `id` field.
    MissingResponseId,
    /// The object has no `output` array.
    MissingOutput,
    /// The `output` field is present but not an array.
    MalformedOutput,
    /// A message item states no `content`.
    MessageContentMissing,
    /// A message item has a `content` field that is not an array.
    MessageContentNotArray,
    /// An `output_text` or `refusal` part states no usable string field.
    MalformedTextPart,
    /// A message item whose role is absent or not exactly `"assistant"`.
    NonAssistantRole { role: Option<String> },
    /// An output item type this classifier does not know (rig-core would
    /// call it opaque). The shape cannot be fully trusted.
    UnsupportedItem { item_type: Option<String> },
    /// A message content part type this classifier does not know.
    UnsupportedPart { part_type: Option<String> },
    /// An output item explicitly states a status other than `completed`.
    ItemNotCompleted { status: Option<String> },
    /// A completed-status body whose assistant text is empty.
    EmptyAssistantText,
    /// A `2xx` status that is not the authoritative `200`.
    SuccessUnconfirmed { status: u16 },
    /// A `3xx` receipt: redirects are never followed by the bounded
    /// transport.
    Redirect { status: u16 },
    /// A non-success receipt whose body did not parse as JSON.
    NonSuccessUnparseable { status: u16 },
    /// A non-success receipt whose body parsed but stated no structured
    /// error.
    NonSuccessUnstructured { status: u16 },
}

impl Display for Indeterminate {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadUnparseable => formatter.write_str("payload unparseable"),
            Self::PayloadNotObject => formatter.write_str("payload is not an object"),
            Self::LegacyFallbackBody => formatter.write_str("legacy fallback string body"),
            Self::LegacyFallbackSynthetic => formatter.write_str("legacy synthetic empty output"),
            Self::MissingStatus => formatter.write_str("no explicit body status"),
            Self::MalformedStatus => formatter.write_str("body status is not a string"),
            Self::MissingResponseId => formatter.write_str("no non-empty response id"),
            Self::MissingOutput => formatter.write_str("no output array"),
            Self::MalformedOutput => formatter.write_str("output is not an array"),
            Self::MessageContentMissing => formatter.write_str("message states no content"),
            Self::MessageContentNotArray => formatter.write_str("message content is not an array"),
            Self::MalformedTextPart => formatter.write_str("text part states no usable text"),
            Self::NonAssistantRole { .. } => formatter.write_str("missing or non-assistant role"),
            Self::UnsupportedItem { .. } => formatter.write_str("unsupported item type"),
            Self::UnsupportedPart { .. } => formatter.write_str("unsupported content part"),
            Self::ItemNotCompleted { .. } => formatter.write_str("output item not completed"),
            Self::EmptyAssistantText => formatter.write_str("assistant text is empty"),
            Self::SuccessUnconfirmed { status } => {
                write!(formatter, "success unconfirmed at http {status}")
            }
            Self::Redirect { status } => write!(formatter, "redirect receipt at http {status}"),
            Self::NonSuccessUnparseable { status } => {
                write!(formatter, "http {status} with unparseable body")
            }
            Self::NonSuccessUnstructured { status } => {
                write!(formatter, "http {status} without a structured error")
            }
        }
    }
}

impl fmt::Debug for Indeterminate {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

impl fmt::Debug for IncompleteReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

impl fmt::Debug for KnownTerminalFailure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

impl fmt::Debug for CompletedTerminal {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompletedTerminal")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for ToolUseTerminal {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToolUseTerminal")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for TerminalCall {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TerminalCall")
            .finish_non_exhaustive()
    }
}

impl OnceResponse {
    /// Classify this receipt without performing I/O or scheduling a retry.
    #[must_use]
    pub fn classify_terminal(&self) -> TerminalOutcome {
        classify_terminal(self)
    }
}

fn classify_terminal(response: &OnceResponse) -> TerminalOutcome {
    match response.status {
        status if status == AUTHORITATIVE_SUCCESS_STATUS => classify_success(response),
        200..=299 => TerminalOutcome::Indeterminate(Indeterminate::SuccessUnconfirmed {
            status: response.status,
        }),
        300..=399 => TerminalOutcome::Indeterminate(Indeterminate::Redirect {
            status: response.status,
        }),
        _ => classify_non_success(response),
    }
}

fn classify_success(response: &OnceResponse) -> TerminalOutcome {
    let body = match serde_json::from_slice::<Value>(&response.body) {
        Ok(body) => body,
        Err(_) => return TerminalOutcome::Indeterminate(Indeterminate::PayloadUnparseable),
    };
    if let Some(defect) = body_defect(&body) {
        return TerminalOutcome::Indeterminate(defect);
    }
    // Strict queue-only contract: an explicit string status is required.
    match body.get("status") {
        None => return TerminalOutcome::Indeterminate(Indeterminate::MissingStatus),
        Some(Value::String(_)) => {}
        Some(_) => return TerminalOutcome::Indeterminate(Indeterminate::MalformedStatus),
    }
    if let Some(failure) = status_failure(&body) {
        return TerminalOutcome::KnownTerminalFailure(failure);
    }
    // Status is exactly "completed" here; contradictions stay known.
    if body
        .get("incomplete_details")
        .is_some_and(|details| !details.is_null())
    {
        return TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: incomplete_reason(&body),
        });
    }
    if body.get("error").is_some_and(|error| !error.is_null()) {
        let (code, message) = error_fields(&body);
        return TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderError {
            code,
            message,
        });
    }
    let response_id = match response_id(&body) {
        Some(response_id) => response_id,
        None => return TerminalOutcome::Indeterminate(Indeterminate::MissingResponseId),
    };
    let items = match output_items(&body) {
        Ok(items) => items,
        Err(defect) => return TerminalOutcome::Indeterminate(defect),
    };
    resolve_scan(scan_items(items), response_id)
}

fn classify_non_success(response: &OnceResponse) -> TerminalOutcome {
    let status = response.status;
    let body = match serde_json::from_slice::<Value>(&response.body) {
        Ok(body) => body,
        Err(_) => {
            return TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnparseable { status });
        }
    };
    // Legacy fallback artifacts and non-object bodies are recognized on
    // every path, not only the success path.
    if let Some(defect) = body_defect(&body) {
        return TerminalOutcome::Indeterminate(defect);
    }
    if body.get("error").is_some_and(|error| !error.is_null()) {
        let (code, message) = error_fields(&body);
        return TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::HttpError {
            status,
            code,
            message,
        });
    }
    TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status })
}

/// Legacy fallback artifacts and non-object bodies, checked before any
/// semantic signal is read. The synthetic shape is exact: a single `output`
/// key holding an empty array. Near-shapes with extra keys classify on
/// their own signals.
fn body_defect(body: &Value) -> Option<Indeterminate> {
    if body.is_string() {
        return Some(Indeterminate::LegacyFallbackBody);
    }
    if !body.is_object() {
        return Some(Indeterminate::PayloadNotObject);
    }
    let object = body.as_object()?;
    if object.len() == 1
        && object.contains_key("output")
        && object
            .get("output")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        return Some(Indeterminate::LegacyFallbackSynthetic);
    }
    None
}

/// The documented body-status taxonomy (rig-core `finish_reason_of`),
/// reached only after the explicit-string-status gate. `completed` returns
/// `None`; contradictions are handled by the caller.
fn status_failure(body: &Value) -> Option<KnownTerminalFailure> {
    let status = body.get("status").and_then(Value::as_str)?;
    match status {
        "completed" => None,
        "incomplete" => Some(KnownTerminalFailure::Incomplete {
            reason: incomplete_reason(body),
        }),
        "failed" | "cancelled" => {
            let (code, message) = error_fields(body);
            Some(KnownTerminalFailure::ProviderFailed {
                status: status.to_owned(),
                code,
                message,
            })
        }
        "queued" | "in_progress" => Some(KnownTerminalFailure::EndedWhile {
            status: status.to_owned(),
        }),
        other => Some(KnownTerminalFailure::UnknownStatus {
            status: other.to_owned(),
        }),
    }
}

fn incomplete_reason(body: &Value) -> IncompleteReason {
    let reason = body
        .get("incomplete_details")
        .and_then(|details| details.get("reason"))
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty());
    match reason {
        Some("max_output_tokens") => IncompleteReason::MaxOutputTokens,
        Some("content_filter") => IncompleteReason::ContentFilter,
        Some(reason) => IncompleteReason::Other(reason.to_owned()),
        None => IncompleteReason::Unstated,
    }
}

fn output_items(body: &Value) -> Result<&[Value], Indeterminate> {
    match body.get("output") {
        None => Err(Indeterminate::MissingOutput),
        Some(value) => value
            .as_array()
            .map(Vec::as_slice)
            .ok_or(Indeterminate::MalformedOutput),
    }
}

/// The provider-stated response id: a non-empty string, required by the
/// strict contract.
fn response_id(body: &Value) -> Option<String> {
    body.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

/// Extracted `error.code` / `error.message` when the body states a
/// structured `error` object; both absent otherwise (a non-object error
/// still marks failure, per the callers' non-null gate).
fn error_fields(body: &Value) -> (Option<String>, Option<String>) {
    let object = body
        .get("error")
        .filter(|error| !error.is_null())
        .and_then(|error| error.as_object());
    let code = object
        .and_then(|object| object.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let message = object
        .and_then(|object| object.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    (code, message)
}

/// The accumulated signals of one output scan, in document order.
#[derive(Default)]
struct Scan {
    /// The first structural defect encountered, in document order.
    defect: Option<Indeterminate>,
    texts: Vec<String>,
    refusals: Vec<String>,
    calls: Vec<TerminalCall>,
    reasoning: Vec<String>,
}

impl Scan {
    fn record_defect(&mut self, defect: Indeterminate) {
        if self.defect.is_none() {
            self.defect = Some(defect);
        }
    }
}

fn scan_items(items: &[Value]) -> Scan {
    items.iter().fold(Scan::default(), scan_item)
}

fn scan_item(mut scan: Scan, item: &Value) -> Scan {
    if let Some(status) = item.get("status")
        && status.as_str() != Some("completed")
    {
        scan.record_defect(Indeterminate::ItemNotCompleted {
            status: status.as_str().map(str::to_owned),
        });
        return scan;
    }
    match item.get("type").and_then(Value::as_str) {
        Some("message") => scan = scan_message(scan, item),
        Some("reasoning") => scan = scan_reasoning(scan, item),
        Some("function_call" | "custom_tool_call") => scan.calls.push(scan_call(item)),
        other => scan.record_defect(Indeterminate::UnsupportedItem {
            item_type: other.map(str::to_owned),
        }),
    }
    scan
}

/// A message item must state role exactly `"assistant"` (strict contract;
/// absent role is a defect, diverging deliberately from rig-core's
/// role-blind `Kind::of`) and an array `content`.
fn scan_message(mut scan: Scan, item: &Value) -> Scan {
    let role = item.get("role").and_then(Value::as_str);
    if role != Some("assistant") {
        scan.record_defect(Indeterminate::NonAssistantRole {
            role: role.map(str::to_owned),
        });
        return scan;
    }
    match item.get("content") {
        None => scan.record_defect(Indeterminate::MessageContentMissing),
        Some(content) => match content.as_array() {
            Some(parts) => scan = parts.iter().fold(scan, scan_part),
            None => scan.record_defect(Indeterminate::MessageContentNotArray),
        },
    }
    scan
}

/// One message content part. Refusal is recorded before type dispatch, so a
/// part stating both text and refusal resolves as a refusal turn (matching
/// `resolve_scan` priority). Raw string parts follow rig-core `text_of`:
/// empties contribute nothing and are filtered at resolution.
fn scan_part(mut scan: Scan, part: &Value) -> Scan {
    if let Some(text) = part.as_str() {
        scan.texts.push(text.to_owned());
        return scan;
    }

    let kind = part.get("type");
    let part_type = kind.and_then(Value::as_str);
    if kind.is_some() && !matches!(part_type, Some("output_text" | "refusal")) {
        scan.record_defect(Indeterminate::UnsupportedPart {
            part_type: part_type.map(str::to_owned),
        });
        return scan;
    }
    if let Some(refusal) = part.get("refusal") {
        match refusal.as_str().filter(|s| !s.is_empty()) {
            Some(text) => scan.refusals.push(text.to_owned()),
            None => scan.record_defect(Indeterminate::MalformedTextPart),
        }
    } else if part_type == Some("refusal") {
        scan.record_defect(Indeterminate::MalformedTextPart);
    }
    if part_type != Some("refusal") {
        match part.get("text") {
            Some(Value::String(text)) => scan.texts.push(text.clone()),
            None if part_type.is_none() && part.get("refusal").is_some() => {}
            None if part_type.is_none() => {
                scan.record_defect(Indeterminate::UnsupportedPart { part_type: None })
            }
            _ => scan.record_defect(Indeterminate::MalformedTextPart),
        }
    }
    scan
}

/// Reasoning is typed non-effect text (rig-core `text_of` basis): summary
/// when present, else raw content, joined per item. Malformed reasoning
/// parts are skipped rather than fatal: reasoning never gates completion.
fn scan_reasoning(mut scan: Scan, item: &Value) -> Scan {
    let summary = join_texts(item.get("summary"));
    let reasoning = if summary.is_empty() {
        join_texts(item.get("content"))
    } else {
        summary
    };
    if !reasoning.is_empty() {
        scan.reasoning.push(reasoning);
    }
    scan
}

fn join_texts(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n\n")
        })
        .unwrap_or_default()
}

/// `arguments`/`input` verbatim, following rig-core `arguments_of`: empty
/// strings and null state nothing; any other value is kept as its JSON
/// text. Divergence: custom-tool `input` stays verbatim instead of
/// rig-core's `{"input": ...}` replay wrapping.
fn verbatim_text(item: &Value, key: &str) -> Option<String> {
    match item.get(key)? {
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn scan_call(item: &Value) -> TerminalCall {
    let key = if item.get("type").and_then(Value::as_str) == Some("custom_tool_call") {
        "input"
    } else {
        "arguments"
    };
    let field = |name: &str| item.get(name).and_then(Value::as_str).map(str::to_owned);
    TerminalCall {
        item_id: field("id"),
        call_id: field("call_id"),
        name: field("name"),
        arguments: verbatim_text(item, key),
    }
}

/// Resolve scanned signals in strict priority order: first structural
/// defect, then refusal, then calls, then empty text, then completed.
fn resolve_scan(scan: Scan, response_id: String) -> TerminalOutcome {
    if let Some(defect) = scan.defect {
        return TerminalOutcome::Indeterminate(defect);
    }
    if !scan.refusals.is_empty() {
        return TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
            refusals: scan.refusals,
        });
    }
    if !scan.calls.is_empty() {
        return TerminalOutcome::ToolUse(ToolUseTerminal {
            response_id,
            calls: scan.calls,
        });
    }
    let text_parts: Vec<String> = scan
        .texts
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();
    if text_parts.is_empty() {
        return TerminalOutcome::Indeterminate(Indeterminate::EmptyAssistantText);
    }
    TerminalOutcome::Completed(CompletedTerminal::assemble(
        response_id,
        text_parts,
        scan.reasoning,
    ))
}

#[cfg(test)]
#[path = "responses_terminal_tests.rs"]
mod tests;
