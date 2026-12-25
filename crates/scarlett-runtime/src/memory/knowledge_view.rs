use serde_json::{Map, Value, json};

use crate::memory::js::truthy;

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
