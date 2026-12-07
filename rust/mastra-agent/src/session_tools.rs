//! Decision parts of `tools/session-tools.js`: session title derivation, model
//! catalog wording, the preflight refusals of `factory_switch_session_model` and
//! `factory_start_session`, the side-session model choice, and the zod input
//! checks of both tools. Catalog, credential and session I/O stay with the caller.
//! Replay: `tests/session_tools_replay.rs` (fixtures in `tests/fixtures/session_tools.json`).

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::js_text::js_trim;

pub const TITLE_LENGTH: usize = 120;
pub const LISTED_MODELS: usize = 8;

/// The caller's identity and the session it runs in (`createFactorySessionTools` scope).
pub struct ToolScope {
    pub org_id: String,
    pub factory_project_id: String,
    pub user_id: String,
    pub session_id: String,
    pub interactive: bool,
}

/// The Factory session row fields the preflight checks read.
pub struct SessionRow {
    pub org_id: String,
    pub factory_project_id: Option<String>,
    pub user_id: String,
    pub origin_session_id: Option<String>,
}

/// Models a session may switch to: `usable` runs now, `known` also includes models
/// that exist but lack a credential for their provider in this scope.
pub struct ModelCatalog {
    pub usable: Vec<String>,
    pub known: BTreeSet<String>,
    pub scope_label: &'static str,
}

/// `titleFrom`: the first non-blank line, trimmed, cut to 120 UTF-16 units.
/// A cut inside a surrogate pair is dropped; the original keeps the lone half,
/// which a Rust `String` cannot hold.
pub fn title_from(prompt: &str) -> String {
    let base = prompt
        .split('\n')
        .find(|line| !js_trim(line).is_empty())
        .unwrap_or(prompt);
    utf16_prefix(js_trim(base), TITLE_LENGTH).to_owned()
}

fn utf16_prefix(text: &str, limit: usize) -> &str {
    let mut units = 0;
    let mut end = 0;
    for (index, c) in text.char_indices() {
        let width = c.len_utf16();
        if units + width > limit {
            break;
        }
        units += width;
        end = index + c.len_utf8();
    }
    &text[..end]
}

/// Label for a tenant-scoped catalog: `modelScope === "factory" ? "Factory" : "session owner"`,
/// with a missing credential scope read as `"user"`.
pub fn tenant_scope_label(credential_scope: Option<&str>) -> &'static str {
    if credential_scope.unwrap_or("user") == "factory" {
        "Factory"
    } else {
        "session owner"
    }
}

/// `unrunnableModelError`: the refusal text for a model the session cannot run.
pub fn unrunnable_model_error(model_id: &str, catalog: &ModelCatalog) -> String {
    let options = if catalog.usable.is_empty() {
        " No models are available to it; connect a provider credential first.".to_owned()
    } else {
        let listed: Vec<&str> = catalog
            .usable
            .iter()
            .take(LISTED_MODELS)
            .map(String::as_str)
            .collect();
        let more = if catalog.usable.len() > LISTED_MODELS {
            ", …"
        } else {
            ""
        };
        format!(" Models available to it: {}{more}.", listed.join(", "))
    };
    if catalog.known.contains(model_id) {
        format!(
            "Model {model_id} exists, but this session's credential scope ({}) has no credential for its provider.{options}",
            catalog.scope_label
        )
    } else {
        format!("Unknown model {model_id}.{options}")
    }
}

/// Refusal for `factory_switch_session_model`, checked in the original's order:
/// ownership of the row, the no-person gate, then messaging availability. `messaging_available`
/// is called only once both pass, as the original calls `deps.messaging()` only at that point.
pub fn switch_preflight_error(
    scope: &ToolScope,
    session_id: &str,
    row: Option<&SessionRow>,
    messaging_available: impl FnOnce() -> bool,
) -> Option<&'static str> {
    let owned = row.is_some_and(|row| {
        row.org_id == scope.org_id
            && row.factory_project_id.as_deref() == Some(scope.factory_project_id.as_str())
            && row.user_id == scope.user_id
    });
    if !owned {
        return Some("Session not found or not owned by you in this Factory.");
    }
    let origin_is_scope =
        row.and_then(|row| row.origin_session_id.as_deref()) == Some(scope.session_id.as_str());
    if !scope.interactive && session_id != scope.session_id && !origin_is_scope {
        return Some(
            "Without a person in this turn, only this session and the side sessions it started can switch models.",
        );
    }
    if !messaging_available() {
        return Some("Session model switching is not available on this server.");
    }
    None
}

/// Refusal for `factory_start_session` before any session is created.
pub fn start_preflight_error(
    has_parent_row: bool,
    has_source_control: bool,
    messaging_available: bool,
) -> Option<&'static str> {
    if !has_parent_row || !has_source_control {
        return Some("This session has no Factory session row to start from.");
    }
    if !messaging_available {
        return Some("Starting sessions is not available on this server.");
    }
    None
}

/// The model a side session starts on. `inherited` is read only when no `model` is
/// given (the original skips that read otherwise). An inherited model the catalog
/// cannot run is dropped silently; an explicit one is refused.
pub fn requested_model(
    model: Option<&str>,
    inherited: Option<&str>,
    catalog: &ModelCatalog,
) -> Result<Option<String>, String> {
    let requested = match model {
        Some(model) => Some(model),
        None => {
            inherited.filter(|inherited| catalog.usable.iter().any(|usable| usable == inherited))
        }
    };
    match requested {
        Some(id) if !catalog.usable.iter().any(|usable| usable == id) => {
            Err(unrunnable_model_error(id, catalog))
        }
        other => Ok(other.map(str::to_owned)),
    }
}

/// Credential resource of a new side session: the owner for a private parent, else the project.
pub fn kickoff_resource_id(parent_is_private: bool, user_id: &str, project_id: &str) -> String {
    if parent_is_private {
        user_id
    } else {
        project_id
    }
    .to_owned()
}

/// Resource of the parent's thread; the session id stands in when the thread is missing.
pub fn parent_resource_id(
    parent_thread_id: Option<&str>,
    queried_resource_id: Option<&str>,
    session_id: &str,
) -> String {
    match parent_thread_id {
        Some(_) => queried_resource_id.unwrap_or(session_id),
        None => session_id,
    }
    .to_owned()
}

/// Input checks of both tools (zod): strict keys, strings trimmed, then length
/// bounds counted in UTF-16 units. Returns the trimmed object, or `None` on refusal.
pub fn parse_switch_input(args: &Value) -> Option<Value> {
    parse_object(args, &[("sessionId", true, 200), ("modelId", false, 200)])
}

pub fn parse_start_input(args: &Value) -> Option<Value> {
    parse_object(
        args,
        &[
            ("prompt", true, 8000),
            ("title", false, TITLE_LENGTH),
            ("model", false, 200),
        ],
    )
}

fn parse_object(args: &Value, rules: &[(&str, bool, usize)]) -> Option<Value> {
    let object = args.as_object()?;
    if object
        .keys()
        .any(|key| !rules.iter().any(|(name, _, _)| name == key))
    {
        return None;
    }
    let mut out = Map::new();
    for &(key, required, max) in rules {
        match object.get(key) {
            None if required => return None,
            None => {}
            Some(value) => {
                let trimmed = js_trim(value.as_str()?);
                let units = trimmed.encode_utf16().count();
                if !(1..=max).contains(&units) {
                    return None;
                }
                out.insert(key.to_owned(), Value::String(trimmed.to_owned()));
            }
        }
    }
    Some(Value::Object(out))
}
