//! Port of `tools/sessions-state-processor.js`: the `<factory-sessions>` state signal. A user
//! session sees the side sessions it started and the work items it follows; a worker sees who it
//! reports to. Silent until there is something to show.

pub mod render;
pub mod scope;
pub mod side;
pub mod store;

use serde_json::{Map, Value, json};

use crate::js::{self, Thrown};
use crate::signal::{StateSnapshot, digest16, escape_text};
use scope::{Scope, ScopeInput, ScopeKind, resolve_scope};
use side::{item_label, user_state};
use store::SessionsStore;

pub const STATE_ID: &str = "factory-sessions";
const EMPTY_CACHE_KEY: &str = "empty";
const PROGRESS_ASK: &str = "On long work, send a progress report after each plan step.";

/// One `computeStateSignal` call, with the request context and context window already resolved.
#[derive(Debug, Clone)]
pub struct SessionsInput<'a> {
    pub scope: ScopeInput,
    /// `this.#deps.now?.() ?? Date.now()`, in epoch milliseconds.
    pub now_ms: i64,
    /// `Boolean(lastSnapshot) && contextWindow.hasSnapshot`.
    pub has_base: bool,
    /// `tracking?.currentCacheKey ?? lastSnapshot?.metadata?.state?.cacheKey`. `None` is
    /// `undefined`; `Some(Value::Null)` is a JSON `null`, which the dist compares differently.
    pub previous: Option<&'a Value>,
}

/// `FactorySessionsStateProcessor.computeStateSignal`. `Ok(None)` is the original's silence;
/// `Err` is the original's throw.
pub fn compute_state_signal<S: SessionsStore + ?Sized>(
    store: &S,
    input: &SessionsInput<'_>,
) -> Result<Option<StateSnapshot>, Thrown> {
    let Some(scope) = resolve_scope(store, &input.scope)? else {
        return Ok(None);
    };
    let previous = if input.has_base { input.previous } else { None };
    let cleared = previous.is_some() && !is_key(previous, EMPTY_CACHE_KEY);

    if scope.kind == ScopeKind::Worker {
        let Some(contents) = worker_line(store, &scope)? else {
            if !cleared {
                return Ok(None);
            }
            return Ok(Some(snapshot(
                EMPTY_CACHE_KEY.to_owned(),
                "This session is not reporting on any work now.".to_owned(),
                json!({}),
                counts(&[("entries", 0)]),
            )));
        };
        let cache_key = cache_key_for(&json!(&contents));
        if is_key(previous, &cache_key) {
            return Ok(None);
        }
        return Ok(Some(snapshot(
            cache_key,
            escape_text(&contents),
            json!({ "worker": contents }),
            counts(&[("entries", 1)]),
        )));
    }

    let state = user_state(store, &scope, input.now_ms)?;
    let state_value = render::state_json(&state);
    if state.side.is_empty() && state.following.is_empty() && !state.started_side_sessions {
        if !cleared {
            return Ok(None);
        }
        return Ok(Some(snapshot(
            EMPTY_CACHE_KEY.to_owned(),
            "No sub-sessions or followed work items.".to_owned(),
            state_value,
            counts(&[("entries", 0)]),
        )));
    }
    let contents = render::render(&state)?;
    let cache_key = cache_key_for(&json!({ "state": &state_value, "contents": &contents }));
    if is_key(previous, &cache_key) {
        return Ok(None);
    }
    let attributes = counts(&[
        ("sideSessions", state.side.len()),
        ("following", state.following.len()),
    ]);
    Ok(Some(snapshot(cache_key, contents, state_value, attributes)))
}

/// `previousKey === key` for a previous key that is a string.
fn is_key(previous: Option<&Value>, key: &str) -> bool {
    matches!(previous, Some(Value::String(text)) if text == key)
}

/// `workerLine`: what a worker session reports, `None` when it reports on nothing.
fn worker_line<S: SessionsStore + ?Sized>(
    store: &S,
    scope: &Scope,
) -> Result<Option<String>, Thrown> {
    if let Some(origin) = &scope.origin {
        return Ok(Some(format!(
            "Started by session {} (thread {}). Report back with factory_message_origin. {PROGRESS_ASK}",
            origin.session_id, origin.thread_id
        )));
    }
    let Some(binding) =
        store.active_run_binding(&scope.org_id, &scope.factory_project_id, &scope.session_id)?
    else {
        return Ok(None);
    };
    let following = store
        .subscriber_sessions(&scope.org_id, &binding.work_item_id)?
        .iter()
        .filter(|session| session.as_str() != scope.session_id.as_str())
        .count();
    if following == 0 {
        return Ok(None);
    }
    let label = match store.item_for_project(
        &scope.org_id,
        &scope.factory_project_id,
        &binding.work_item_id,
    )? {
        Some(item) => item_label(&item),
        None => binding.work_item_id.clone(),
    };
    let plural = if following == 1 { "" } else { "s" };
    Ok(Some(format!(
        "Working on {label} as {role}. Reports go to {following} following session{plural}. {PROGRESS_ASK}",
        role = binding.role
    )))
}

fn cache_key_for(value: &Value) -> String {
    format!("sessions:{}", digest16(&js::json_stringify(value)))
}

fn snapshot(
    cache_key: String,
    contents: String,
    value: Value,
    attributes: Map<String, Value>,
) -> StateSnapshot {
    StateSnapshot {
        id: STATE_ID,
        cache_key,
        tag_name: "factory-sessions",
        contents,
        value: json!({ "sessions": value }),
        attributes: Some(attributes),
    }
}

fn counts(pairs: &[(&str, usize)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, count)| ((*key).to_owned(), Value::from(*count)))
        .collect()
}
