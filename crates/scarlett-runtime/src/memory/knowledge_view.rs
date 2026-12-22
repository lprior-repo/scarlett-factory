use serde_json::{Map, Value, json};

use crate::memory::js::truthy;
use crate::memory::knowledge_params::is_project_uuid;
use crate::memory::knowledge_scope::{SessionScopes, SessionState, resolve_session_scopes};

#[derive(Debug, Clone, PartialEq)]
pub struct RouteRefusal {
    pub status: u16,
    pub body: Value,
}

fn refusal(status: u16, body: Value) -> RouteRefusal {
    RouteRefusal { status, body }
}

pub fn bad_request(message: &str) -> RouteRefusal {
    refusal(400, json!({ "error": "bad_request", "message": message }))
}

pub fn limit_refusal(name: &str, max: u64) -> RouteRefusal {
    bad_request(&format!("{name} must be an integer from 1 to {max}."))
}

pub fn search_query_refusal(limit: usize) -> RouteRefusal {
    bad_request(&format!("q must be at most {limit} characters."))
}

pub struct ViewFacts<'a> {
    pub tenant_present: bool,
    pub org_id: Option<&'a str>,
    pub project_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewScopes {
    pub scopes: Vec<String>,
}

pub fn resolve_view(
    facts: &ViewFacts<'_>,
    project_exists: impl FnOnce(&str, &str) -> bool,
    runtime_available: impl FnOnce() -> bool,
    host_scopes: &[String],
) -> Result<ViewScopes, RouteRefusal> {
    if !facts.tenant_present {
        return Err(refusal(401, json!({ "error": "unauthorized" })));
    }
    let Some(org_id) = facts.org_id.filter(|org| !org.is_empty()) else {
        return Err(refusal(
            403,
            json!({ "error": "organization_required", "message": "Knowledge requires an organization." }),
        ));
    };
    let project_id = match facts.project_id {
        Some(id) if is_project_uuid(id) => id,
        _ => return Err(refusal(404, json!({ "error": "Project not found" }))),
    };
    if !project_exists(org_id, project_id) {
        return Err(refusal(404, json!({ "error": "Project not found" })));
    }
    if !runtime_available() {
        return Err(refusal(
            503,
            json!({
                "error": "knowledge_unavailable",
                "message": "The configured Knowledge runtime is unavailable."
            }),
        ));
    }
    let scope_input = SessionState {
        factory_project_id: Some(project_id.to_owned()),
        factory_org_id: Some(org_id.to_owned()),
        factory_org_unresolved: false,
    };
    match resolve_session_scopes(&scope_input, host_scopes) {
        SessionScopes::Resolved(scopes) => Ok(ViewScopes { scopes }),
        SessionScopes::Unresolved { reason } => Err(refusal(
            403,
            json!({ "error": "organization_required", "message": reason }),
        )),
    }
}

pub struct ChangeEvent<'a> {
    pub kind: &'a str,
    pub op: &'a str,
    pub page_id: Option<&'a str>,
    pub scope_id: Option<&'a str>,
    pub from_scope_id: Option<&'a str>,
    pub at: &'a str,
}

pub fn visible_change(event: &ChangeEvent<'_>, readable: impl Fn(&str) -> bool) -> Option<Value> {
    let is_readable = |id: Option<&str>| id.is_some_and(&readable);
    let page = is_readable(event.page_id);
    let scope = is_readable(event.scope_id);
    let from_scope = is_readable(event.from_scope_id);
    if !page && !scope && !from_scope {
        return None;
    }
    let mut out = Map::new();
    out.insert("kind".to_owned(), Value::from(event.kind));
    out.insert("op".to_owned(), Value::from(event.op));
    if let (true, Some(page_id)) = (page, event.page_id) {
        out.insert("pageId".to_owned(), Value::from(page_id));
    }
    if let (true, Some(scope_id)) = (scope, event.scope_id) {
        out.insert("scopeId".to_owned(), Value::from(scope_id));
    }
    out.insert("at".to_owned(), Value::from(event.at));
    Some(Value::Object(out))
}

pub fn with_display_label(mut page: Value, label_for: impl Fn(&str) -> Option<String>) -> Value {
    let is_scope = truthy(page.get("isScope"));
    let address = page
        .get("address")
        .and_then(Value::as_str)
        .filter(|address| is_scope && !address.is_empty())
        .map(str::to_owned);
    let Some(address) = address else {
        return page;
    };
    let Some(label) = label_for(&address).filter(|label| !label.is_empty()) else {
        return page;
    };
    if let Value::Object(map) = &mut page {
        map.insert("displayLabel".to_owned(), Value::from(label));
    }
    page
}
