use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::agents::js_text::js_trim;

pub const TITLE_LENGTH: usize = 120;
pub const LISTED_MODELS: usize = 8;

pub struct ToolScope {
    pub org_id: String,
    pub factory_project_id: String,
    pub user_id: String,
    pub session_id: String,
    pub interactive: bool,
}

pub struct SessionRow {
    pub org_id: String,
    pub factory_project_id: Option<String>,
    pub user_id: String,
    pub origin_session_id: Option<String>,
}

pub struct ModelCatalog {
    pub usable: Vec<String>,
    pub known: BTreeSet<String>,
    pub scope_label: &'static str,
}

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

pub fn tenant_scope_label(credential_scope: Option<&str>) -> &'static str {
    if credential_scope.unwrap_or("user") == "factory" {
        "Factory"
    } else {
        "session owner"
    }
}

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

pub fn kickoff_resource_id(parent_is_private: bool, user_id: &str, project_id: &str) -> String {
    if parent_is_private {
        user_id
    } else {
        project_id
    }
    .to_owned()
}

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
