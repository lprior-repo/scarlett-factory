//! Port of the `#resolveView` gate and the route payload helpers in `@mastra/factory`
//! `routes/knowledge.js`. Each caller-side I/O (auth, project store, Knowledge runtime, read scope)
//! is a fact or closure the caller supplies; the decisions and refusal bodies are here.
use serde_json::{Map, Value, json};

use crate::js::truthy;
use crate::knowledge_params::is_project_uuid;
use crate::knowledge_scope::{SessionScopes, SessionState, resolve_session_scopes};

/// A refusal: the HTTP status and the JSON body the route answers with.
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

/// `#resolveView` after the caller's auth lookup: the tenant org, the project id shape, the project's
/// existence, the Knowledge runtime, and the scopes the org and project resolve to, in the original's
/// order.
pub struct ViewFacts<'a> {
    /// `tenant` from auth: `None` is no authenticated tenant.
    pub tenant_present: bool,
    pub org_id: Option<&'a str>,
    /// The `:id` path parameter.
    pub project_id: Option<&'a str>,
}

/// The session scopes a caller may read under, once every gate has passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewScopes {
    pub scopes: Vec<String>,
}

/// Runs the view gate. `project_exists` and `runtime_available` are called only where the original
/// performs the lookup, so the I/O order is preserved. `host_scopes` are the deployment's host scopes.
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

/// The page change event a caller sees, before visibility filtering.
pub struct ChangeEvent<'a> {
    pub kind: &'a str,
    pub op: &'a str,
    pub page_id: Option<&'a str>,
    pub scope_id: Option<&'a str>,
    pub from_scope_id: Option<&'a str>,
    /// The change's instant, already rendered as ISO-8601 UTC (`Date#toISOString`).
    pub at: &'a str,
}

/// `visibleChange`: the event with only the ids the caller may read, or `None` when neither the page
/// nor its scope is readable. `readable` answers for one id (for `read === "all"`, always `true`). A
/// change that only leaves a readable `fromScopeId` still reports, without that id.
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

/// `withDisplayLabel`: adds `displayLabel` to a scope page whose address has a declared label. The
/// page is returned unchanged when it is not a scope, has no address, or the label is empty.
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
