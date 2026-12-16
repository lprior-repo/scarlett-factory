//! Strict terminal classification of one bounded Responses receipt.
//!
//! Input is a [`OnceResponse`] from the existing bounded transport
//! ([`crate::rig_http::once::ResponsesOnce`]): exactly one POST, no redirect
//! following, no retry, body capped at `MAX_ONCE_BODY_BYTES`. This module is
//! pure classification for a future queue consumer: it never issues I/O, never
//! mutates the receipt, and never mandates a retry. Retry policy belongs to
//! the consumer; outcome semantics live here.
//!
//! # Completed contract
//!
//! `TerminalOutcome::Completed` is produced only when every authoritative
//! signal agrees:
//!
//! 1. HTTP status is exactly `200` — the sole authoritative success for a
//!    synchronous Responses completion. Other `2xx` codes are not documented
//!    terminal successes for this endpoint (`202` means accepted/queued), so
//!    they classify as `Indeterminate::SuccessUnconfirmed`.
//! 2. The body parses as a JSON object and is not a legacy fallback artifact
//!    (see below).
//! 3. The body `status` is absent or `"completed"`. Absence is treated as
//!    completed on the rig-core 0.47.1 basis
//!    (`responses_api/streaming.rs::finish_reason_of`: `None | Some("completed")`
//!    both end the turn with a stop).
//! 4. The body has no non-null `error` field (rig-core basis: a non-null
//!    `error` marks the response failed).
//! 5. No item states a refusal; no item is a tool call; no item type or
//!    content part is unsupported.
//! 6. Assistant output text is non-empty: at least one `"output_text"` part
//!    with non-empty text, preserved in document order.
//!
//! # Legacy fallback artifacts
//!
//! Two legacy synthesis sites must never masquerade as authoritative
//! success:
//!
//! - `reply_source.rs` falls back to `Value::String(String::from_utf8_lossy)`
//!   for non-2xx bodies that do not parse as JSON. A string body is therefore
//!   `Indeterminate::LegacyFallbackBody`.
//! - `responses_stream.rs::finish` synthesizes exactly `{"output": []}` when
//!   no `response.completed` event arrives. That exact shape is
//!   `Indeterminate::LegacyFallbackSynthetic`.
//!
//! # Known terminal failure versus indeterminate receipt
//!
//! A failure is *known* only when the provider itself stated an authoritative
//! terminal condition: a structured `error` object, a documented `status`
//! (`failed`, `cancelled`, `incomplete`, `queued`, `in_progress`, or an
//! unrecognized status), or a stated refusal. Arbitrary status/error JSON,
//! unparseable or truncated bodies, and non-2xx receipts without a structured
//! error are *indeterminate*: the exchange ended, but the outcome is not
//! provably known. The raw provider body never appears in any outcome; only
//! extracted `error.code` / `error.message` strings and status values do.
//!
//! # Source basis
//!
//! - rig-core 0.47.1 `src/providers/openai/responses_api/streaming.rs`:
//!   `finish_reason_of` (status taxonomy), `provider_message`
//!   (`/error/code`, `/error/message`), `text_of` (message/reasoning text
//!   extraction, refusal inclusion), `Kind` (`message`, `reasoning`,
//!   `function_call`/`custom_tool_call` known; everything else opaque).
//! - `rust/factory-turn/src/reply_source.rs` and
//!   `rust/factory-turn/src/responses_stream.rs`: legacy fallback sites.
//! - `rust/factory-turn/src/responses_wire.rs`: ordered output-text parsing
//!   precedent.

use std::fmt::{self, Display, Formatter};

use serde_json::Value;

use crate::rig_http::once::OnceResponse;

/// The authoritative success status for a synchronous Responses completion.
const AUTHORITATIVE_SUCCESS_STATUS: u16 = 200;

/// Strict terminal classification of one bounded Responses receipt.
///
/// Every variant is terminal for this exchange; none implies a retry.
#[derive(Debug, PartialEq)]
pub enum TerminalOutcome {
    /// Authoritative success: `200` + completed body + non-empty ordered
    /// assistant text, with no calls, refusals, errors, or unsupported shapes.
    Completed(CompletedTerminal),
    /// Authoritative success that ended by requesting tool calls, preserved in
    /// provider document order. Not a text completion; the consumer decides
    /// what to do next.
    ToolUse(ToolUseTerminal),
    /// A provider-stated terminal condition, redacted to extracted fields.
    KnownTerminalFailure(KnownTerminalFailure),
    /// The exchange ended without a provably known outcome.
    Indeterminate(Indeterminate),
}

impl Display for TerminalOutcome {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Completed(completed) => {
                write!(formatter, "completed: {}", completed.assembled_text)
            }
            Self::ToolUse(tool_use) => {
                write!(formatter, "tool use with {} call(s)", tool_use.calls.len())
            }
            Self::KnownTerminalFailure(failure) => write!(formatter, "{failure}"),
            Self::Indeterminate(indeterminate) => write!(formatter, "{indeterminate}"),
        }
    }
}

/// An authoritative completed text turn.
#[derive(Debug, PartialEq)]
pub struct CompletedTerminal {
    /// The provider-stated response id, when present; correlation only.
    pub response_id: Option<String>,
    /// Non-empty `"output_text"` parts in provider document order.
    pub text_parts: Vec<String>,
    /// `text_parts` concatenated in order; non-empty by construction.
    pub assembled_text: String,
    /// Typed non-effect reasoning text per reasoning item, in document order
    /// (summary when present, else raw content), joined per item.
    pub reasoning_summaries: Vec<String>,
}

impl CompletedTerminal {
    fn assemble(
        response_id: Option<String>,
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
#[derive(Debug, PartialEq)]
pub struct TerminalCall {
    /// The item `id`, when stated.
    pub item_id: Option<String>,
    /// The `call_id`, when stated.
    pub call_id: Option<String>,
    /// The tool `name`, when stated.
    pub name: Option<String>,
    /// `arguments` verbatim for a function call; `input` verbatim for a
    /// custom tool call.
    pub arguments: Option<String>,
}

/// An authoritative turn that ended by requesting tool calls.
#[derive(Debug, PartialEq)]
pub struct ToolUseTerminal {
    /// The provider-stated response id, when present.
    pub response_id: Option<String>,
    /// Calls in provider document order.
    pub calls: Vec<TerminalCall>,
}

/// A provider-stated terminal condition, redacted to extracted fields.
#[derive(Debug, PartialEq)]
pub enum KnownTerminalFailure {
    /// HTTP `200` carrying a non-null `error` field (contradictory status).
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
    /// Body `status` is `incomplete`, typed by `incomplete_details.reason`.
    Incomplete { reason: IncompleteReason },
    /// Body `status` ended while the response was still `queued` or
    /// `in_progress` (rig-core treats this as a failed turn).
    EndedWhile { status: String },
    /// Body `status` is present but not a documented terminal status.
    UnknownStatus { status: String },
    /// A message item stated a non-empty refusal. Refusal is the assistant's
    /// message for that turn (rig-core basis), so it is known and terminal,
    /// never a text completion.
    Refusal { refusals: Vec<String> },
    /// A non-2xx receipt whose body carried a structured `error` object.
    HttpError {
        status: u16,
        code: Option<String>,
        message: Option<String>,
    },
}

impl Display for KnownTerminalFailure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderError { code, message } => {
                write!(formatter, "provider error {}", joined(code, message))
            }
            Self::ProviderFailed {
                status,
                code,
                message,
            } => {
                write!(
                    formatter,
                    "provider response {status} {}",
                    joined(code, message)
                )
            }
            Self::Incomplete { reason } => write!(formatter, "incomplete: {reason}"),
            Self::EndedWhile { status } => {
                write!(formatter, "response ended while {status}")
            }
            Self::UnknownStatus { status } => {
                write!(formatter, "unknown status {status}")
            }
            Self::Refusal { refusals } => {
                write!(formatter, "assistant refusal: {}", refusals.join("\n\n"))
            }
            Self::HttpError {
                status,
                code,
                message,
            } => {
                write!(formatter, "http {status} {}", joined(code, message))
            }
        }
    }
}

/// Why a response stated `incomplete`, typed from the provider's own
/// `incomplete_details.reason` (rig-core `finish_reason_of` basis).
#[derive(Debug, PartialEq)]
pub enum IncompleteReason {
    MaxOutputTokens,
    ContentFilter,
    /// Any other provider-stated reason, verbatim.
    Other(String),
    /// `incomplete` stated without a usable reason.
    Unstated,
}

impl Display for IncompleteReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaxOutputTokens => formatter.write_str("max_output_tokens"),
            Self::ContentFilter => formatter.write_str("content_filter"),
            Self::Other(reason) => formatter.write_str(reason),
            Self::Unstated => formatter.write_str("incomplete without a provider reason"),
        }
    }
}

/// The exchange ended without a provably known outcome.
#[derive(Debug, PartialEq)]
pub enum Indeterminate {
    /// The body did not parse as JSON (malformed or truncated). Never a known
    /// terminal failure.
    PayloadUnparseable,
    /// The body parsed but is not a JSON object.
    PayloadNotObject,
    /// The body is the legacy lossy-string fallback (`reply_source.rs`).
    LegacyFallbackBody,
    /// The body is the legacy synthetic `{"output": []}` (`responses_stream.rs`).
    LegacyFallbackSynthetic,
    /// The object has no `output` array.
    MissingOutput,
    /// The `output` field is present but not an array.
    MalformedOutput,
    /// A message item has a `content` field that is not an array.
    MessageContentNotArray,
    /// An `output_text` or refusal part states no usable text.
    MalformedTextPart,
    /// An output item type this classifier does not know (rig-core would call
    /// it opaque). The shape cannot be fully trusted.
    UnsupportedItem { item_type: Option<String> },
    /// A message content part type this classifier does not know.
    UnsupportedPart { part_type: Option<String> },
    /// A completed-status body whose assistant text is empty.
    EmptyAssistantText,
    /// A `2xx` status that is not the authoritative `200`.
    SuccessUnconfirmed { status: u16 },
    /// A `3xx` receipt: redirects are never followed by the bounded transport.
    Redirect { status: u16 },
    /// A non-success receipt whose body did not parse as JSON.
    NonSuccessUnparseable { status: u16 },
    /// A non-success receipt whose body parsed but stated no structured error.
    NonSuccessUnstructured { status: u16 },
}

impl Display for Indeterminate {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadUnparseable => formatter.write_str("payload unparseable"),
            Self::PayloadNotObject => formatter.write_str("payload is not an object"),
            Self::LegacyFallbackBody => formatter.write_str("legacy fallback string body"),
            Self::LegacyFallbackSynthetic => formatter.write_str("legacy synthetic empty output"),
            Self::MissingOutput => formatter.write_str("no output array"),
            Self::MalformedOutput => formatter.write_str("output is not an array"),
            Self::MessageContentNotArray => formatter.write_str("message content is not an array"),
            Self::MalformedTextPart => formatter.write_str("text part states no text"),
            Self::UnsupportedItem { item_type } => {
                write!(
                    formatter,
                    "unsupported item type {}",
                    display_option(item_type)
                )
            }
            Self::UnsupportedPart { part_type } => {
                write!(
                    formatter,
                    "unsupported content part {}",
                    display_option(part_type)
                )
            }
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

/// Classify one bounded Responses receipt. Pure: no I/O, no mutation, no
/// retry mandate.
pub fn classify_terminal(response: &OnceResponse) -> TerminalOutcome {
    match response.status {
        AUTHORITATIVE_SUCCESS_STATUS => classify_success(response),
        201..=299 => TerminalOutcome::Indeterminate(Indeterminate::SuccessUnconfirmed {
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
    // rig-core basis: `finish_reason_of` is status-driven; a structured
    // `error` object only supplies message text for failed/cancelled. A
    // non-null `error` on an otherwise terminal status is a contradiction
    // this classifier reports as a known failure rather than silently
    // treating the turn as completed.
    if let Some(failure) = status_failure(&body) {
        return TerminalOutcome::KnownTerminalFailure(failure);
    }
    if let Some(failure) = error_failure(&body) {
        return TerminalOutcome::KnownTerminalFailure(failure);
    }
    let items = match output_items(&body) {
        Ok(items) => items,
        Err(defect) => return TerminalOutcome::Indeterminate(defect),
    };
    resolve_scan(scan_items(items), response_id(&body))
}

fn classify_non_success(response: &OnceResponse) -> TerminalOutcome {
    let status = response.status;
    let body = match serde_json::from_slice::<Value>(&response.body) {
        Ok(body) => body,
        Err(_) => {
            return TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnparseable { status });
        }
    };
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
/// semantic signal is read.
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

/// A non-null `error` field is authoritative: the response failed, whatever
/// the status field or HTTP status says (rig-core basis).
fn error_failure(body: &Value) -> Option<KnownTerminalFailure> {
    body.get("error").filter(|error| !error.is_null())?;
    let (code, message) = error_fields(body);
    Some(KnownTerminalFailure::ProviderError { code, message })
}

/// The documented body-status taxonomy (rig-core `finish_reason_of`).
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

fn response_id(body: &Value) -> Option<String> {
    body.get("id").and_then(Value::as_str).map(str::to_owned)
}

/// Extracted `error.code` / `error.message` when the body states a structured
/// `error` object; both absent when no usable structured error exists.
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

fn joined(code: &Option<String>, message: &Option<String>) -> String {
    [code.as_deref(), message.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(": ")
}

fn display_option(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "(missing)".to_owned())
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
    items
        .iter()
        .fold(Scan::default(), scan_item)
}

fn scan_item(mut scan: Scan, item: &Value) -> Scan {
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

fn scan_message(mut scan: Scan, item: &Value) -> Scan {
    match item.get("content") {
        None => scan,
        Some(content) => match content.as_array() {
            Some(parts) => parts.iter().fold(scan, scan_part),
            None => {
                scan.record_defect(Indeterminate::MessageContentNotArray);
                scan
            }
        },
    }
}

/// One message content part. Rig-core's `text_of` accepts raw string parts
/// and objects stating `text` or `refusal`; this classifier keeps that basis
/// and stays strict about everything else.
fn scan_part(mut scan: Scan, part: &Value) -> Scan {
    if let Some(text) = part.as_str().filter(|text| !text.is_empty()) {
        scan.texts.push(text.to_owned());
        return scan;
    }
    let part_type = part.get("type").and_then(Value::as_str);
    match part_type {
        Some("output_text") => record_text(&mut scan, part, "text", TextTarget::Text),
        Some("refusal") => record_text(&mut scan, part, "refusal", TextTarget::Refusal),
        other => {
            let text = part.get("text").and_then(Value::as_str);
            let refusal = part.get("refusal").and_then(Value::as_str);
            match (text, refusal) {
                (Some(text), _) if !text.is_empty() => scan.texts.push(text.to_owned()),
                (_, Some(refusal)) if !refusal.is_empty() => scan.refusals.push(refusal.to_owned()),
                _ => scan.record_defect(Indeterminate::UnsupportedPart {
                    part_type: other.map(str::to_owned),
                }),
            }
        }
    }
    scan
}

enum TextTarget {
    Text,
    Refusal,
}

fn record_text(scan: &mut Scan, part: &Value, field: &str, target: TextTarget) {
    match part.get(field).and_then(Value::as_str) {
        Some(text) => match target {
            // An empty text part is a valid shape that contributes nothing;
            // resolve_scan filters empties before the completed/empty decision.
            TextTarget::Text => scan.texts.push(text.to_owned()),
            TextTarget::Refusal => {
                if !text.is_empty() {
                    scan.refusals.push(text.to_owned());
                }
            }
        },
        None => scan.record_defect(Indeterminate::MalformedTextPart),
    }
}

/// Reasoning is typed non-effect text (rig-core `text_of` basis): summary when
/// present, else raw content, joined per item. Malformed reasoning parts are
/// skipped rather than fatal: reasoning never gates completion.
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
    let parts: Vec<String> = match value {
        Some(Value::String(text)) if !text.is_empty() => vec![text.clone()],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.as_str()
                    .map(str::to_owned)
                    .or_else(|| part.get("text").and_then(Value::as_str).map(str::to_owned))
            })
            .filter(|text| !text.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    parts.join("\n\n")
}

fn scan_call(item: &Value) -> TerminalCall {
    let field = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
    let arguments = if item.get("type").and_then(Value::as_str) == Some("custom_tool_call") {
        field("input")
    } else {
        field("arguments")
    };
    TerminalCall {
        item_id: field("id"),
        call_id: field("call_id"),
        name: field("name"),
        arguments,
    }
}

/// Resolve scanned signals in strict priority order: first structural defect,
/// then refusal, then calls, then empty text, then completed.
fn resolve_scan(scan: Scan, response_id: Option<String>) -> TerminalOutcome {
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
