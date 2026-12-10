//! Port of `session/work-item-state-processor.ts`: the `<factory-work-item>` state signal. It tells
//! a session about the card it works: its board phase, sources, recorded review state and the PR
//! review procedure. Silent when the session has no active binding to a card.

pub mod branch;
pub mod fields;
pub mod render;
pub mod review;
pub mod source;

use std::collections::HashMap;

use factory_boards::Board;
use factory_boards::semantics::{board_for_work_item, work_item_phase_semantics};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::js::{self, Thrown};
use crate::signal::StateSnapshot;
use render::{RenderInput, render_work_item};

pub const STATE_ID: &str = "factory-work-item";
const VERDICT_TOOL: &str = "factory_record_review_verdict";

/// `getFactorySessionCoordinates(requestContext)`: the four fields that address a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAddress {
    pub factory_project_id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub session_id: String,
}

/// A run binding as this processor reads it: the card it works and the branch it works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItemRunBinding {
    pub id: String,
    pub org_id: String,
    pub work_item_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub factory_project_id: String,
    pub branch: String,
    pub active: bool,
}

/// The storage the processor reads: `findRunBindingBySession`, `storage.get` and the boards.
pub trait WorkItemStore {
    fn run_binding_by_session(
        &self,
        address: &SessionAddress,
    ) -> Result<Option<WorkItemRunBinding>, Thrown>;
    fn work_item(&self, org_id: &str, id: &str) -> Result<Option<Value>, Thrown>;
    fn boards(&self, binding: &WorkItemRunBinding) -> Result<HashMap<String, Board>, Thrown>;
}

/// One `computeStateSignal` call, with the request context and context window already resolved.
pub struct WorkItemInput<'a> {
    /// `undefined` when the request context has no session address.
    pub address: Option<SessionAddress>,
    /// `Boolean(lastSnapshot) && contextWindow.hasSnapshot`.
    pub has_base: bool,
    /// `tracking?.currentCacheKey ?? lastSnapshot?.metadata?.state?.cacheKey`.
    pub previous: Option<&'a Value>,
    /// The steps of the run in progress, for `recordedVerdict`.
    pub steps: &'a [Value],
    /// `factoryUiOrigin()`.
    pub public_origin: Option<String>,
}

fn field<'a>(object: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    object.and_then(|v| v.get(key))
}

fn is_key(previous: Option<&Value>, key: &str) -> bool {
    matches!(previous, Some(Value::String(text)) if text == key)
}

/// `recordedVerdict(steps)`: whether this run recorded a review verdict. A failed call does not
/// count. Only the given steps count.
pub fn recorded_verdict(steps: &[Value]) -> bool {
    steps.iter().any(|step| {
        let parts: Vec<&Value> =
            step.get("content")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |parts| {
                    parts
                        .iter()
                        .filter(|p| p.get("toolName").and_then(Value::as_str) == Some(VERDICT_TOOL))
                        .collect()
                });
        let failed: Vec<Option<&Value>> = parts
            .iter()
            .filter(|p| is_failed_tool_call(p))
            .map(|p| p.get("toolCallId"))
            .collect();
        parts.iter().any(|p| !failed.contains(&p.get("toolCallId")))
    })
}

/// `isFailedToolCallPart`: a `tool-error` part, or a `tool-result` whose output is an error.
fn is_failed_tool_call(part: &Value) -> bool {
    match part.get("type").and_then(Value::as_str) {
        Some("tool-error") => true,
        Some("tool-result") => matches!(
            field(part.get("output"), "type").and_then(Value::as_str),
            Some("error-text" | "error-json")
        ),
        _ => false,
    }
}

/// `cacheKeyOf`: the `work-item:` prefix and the first 32 hex digits of the SHA-256 of the
/// JSON the dist builds.
fn cache_key_of(serialized: &str) -> String {
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex.truncate(32);
    format!("work-item:{hex}")
}

/// `FactoryWorkItemStateProcessor.computeStateSignal`. `Ok(None)` is the original's silence.
pub fn compute_state_signal<S: WorkItemStore + ?Sized>(
    store: &S,
    input: &WorkItemInput<'_>,
) -> Result<Option<StateSnapshot>, Thrown> {
    let Some(address) = &input.address else {
        return Ok(None);
    };
    let Some(binding) = store.run_binding_by_session(address)? else {
        return Ok(None);
    };
    if !binding.active {
        return Ok(None);
    }
    let Some(item) = store.work_item(&binding.org_id, &binding.work_item_id)? else {
        return Ok(None);
    };
    let boards = store.boards(&binding)?;
    if work_item_phase_semantics(&boards, &item).is_none() {
        return Ok(None);
    }
    let verdict_recorded = recorded_verdict(input.steps);
    let sources: Vec<Value> = field(item.get("workItem"), "sources")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |sources| {
            sources
                .iter()
                .map(|s| json!([s.get("id"), s.get("revision")]))
                .collect()
        });
    let key_input = json!([
        item.get("id"),
        item.get("revision"),
        field(item.get("workItem"), "revision"),
        sources,
        binding.id,
        verdict_recorded,
    ]);
    let cache_key = cache_key_of(&js::json_stringify(&key_input));
    let previous = if input.has_base { input.previous } else { None };
    if is_key(previous, &cache_key) {
        return Ok(None);
    }

    let contents = render_work_item(&RenderInput {
        item: &item,
        binding: &binding,
        boards: &boards,
        public_origin: input.public_origin.as_deref(),
        verdict_recorded_this_run: verdict_recorded,
    })?;
    let stage = item
        .get("stages")
        .and_then(|s| s.get(0))
        .cloned()
        .unwrap_or(Value::Null);
    let revision = item.get("revision").cloned().unwrap_or(Value::Null);
    let board = board_for_work_item(&item);
    let mut attributes = serde_json::Map::new();
    attributes.insert("id".to_owned(), js_value(item.get("id")));
    attributes.insert("board".to_owned(), json!(board));
    attributes.insert("stage".to_owned(), stage.clone());
    attributes.insert("revision".to_owned(), revision.clone());
    Ok(Some(StateSnapshot {
        id: STATE_ID,
        cache_key,
        tag_name: STATE_ID,
        contents,
        value: json!({ "workItem": { "id": js_value(item.get("id")), "revision": revision, "stage": stage } }),
        attributes: Some(attributes),
    }))
}

/// A field of the card as a JSON value, `null` when absent.
fn js_value(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}
