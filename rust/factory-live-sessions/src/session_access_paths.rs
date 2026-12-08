//! Route classification of `routes/session-access.js`: which session ids, memory resources and
//! model or thinking-level writes a request addresses. The JS regular expressions are matched by
//! hand here so the crate needs no regex dependency; each function notes the pattern it mirrors.
//!
//! The request body is the field map the server adapter exposes: a JSON object, or the fields of a
//! multipart form with each string field already JSON-parsed when it parses. A non-object body has
//! no fields.

use serde_json::Value;

/// A request as the access guard sees it: method, path, query fields and the decoded body.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a [(String, String)],
    pub body: Option<&'a Value>,
}

/// A query or body field that may be named in both places. `Ambiguous` means they disagree, which
/// the guard answers with a 400 since handlers read one or the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    Absent,
    Value(String),
    Ambiguous,
}

/// The sessions and memory resources a request addresses. `None` when it names a field ambiguously.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Addressed {
    pub session_ids: Vec<String>,
    pub resource_ids: Vec<String>,
}

/// The `/agent-controller/<segment>` prefix of `path`, returning the remainder after it. Every
/// occurrence is yielded, since the JS patterns are unanchored at the start.
fn controller_tails(path: &str) -> impl Iterator<Item = &str> {
    const PREFIX: &str = "/agent-controller/";
    path.match_indices(PREFIX).filter_map(move |(index, _)| {
        let after = &path[index + PREFIX.len()..];
        let end = after.find('/')?;
        (end > 0).then(|| &after[end..])
    })
}

/// The first non-empty path segment (no `/`) at the start of `text`, and what follows it.
fn segment(text: &str) -> Option<(&str, &str)> {
    let end = text.find('/').unwrap_or(text.len());
    (end > 0).then(|| (&text[..end], &text[end..]))
}

/// `/sessions/<id>` followed by `suffix` and an optional trailing slash, anchored at the end.
fn session_with_suffix<'a>(rest: &'a str, suffix: &str) -> Option<&'a str> {
    let after = rest.strip_prefix("/sessions/")?;
    let (id, tail) = segment(after)?;
    let tail = tail.strip_prefix(suffix)?;
    (tail.is_empty() || tail == "/").then_some(id)
}

/// `/agent-controller/[^/]+/sessions/([^/]+)`: the leftmost session id in the path, undecoded.
pub fn session_segment(path: &str) -> Option<&str> {
    controller_tails(path).find_map(|rest| {
        let after = rest.strip_prefix("/sessions/")?;
        segment(after).map(|(id, _)| id)
    })
}

fn controller_tail_matches(path: &str, matches: impl Fn(&str) -> bool) -> bool {
    controller_tails(path).any(matches)
}

/// `/agent-controller/[^/]+/sessions/?$`
pub fn is_create_session(path: &str) -> bool {
    controller_tail_matches(path, |rest| rest == "/sessions" || rest == "/sessions/")
}

/// `/agent-controller/[^/]+/sessions/[^/]+/resource/?$`
pub fn is_set_resource(path: &str) -> bool {
    controller_tail_matches(path, |rest| {
        session_with_suffix(rest, "/resource").is_some()
    })
}

/// `/agent-controller/[^/]+/active-runs/?$`
pub fn is_active_runs(path: &str) -> bool {
    controller_tail_matches(path, |rest| {
        rest == "/active-runs" || rest == "/active-runs/"
    })
}

/// `/agent-controller/[^/]+/sessions/[^/]+/model/?$`
pub fn is_switch_model(path: &str) -> bool {
    controller_tail_matches(path, |rest| session_with_suffix(rest, "/model").is_some())
}

/// `/agent-controller/[^/]+/sessions/[^/]+/state/?$`
pub fn is_set_state(path: &str) -> bool {
    controller_tail_matches(path, |rest| session_with_suffix(rest, "/state").is_some())
}

/// `^/web/config/session-model/?$`
pub fn is_session_model(path: &str) -> bool {
    path == "/web/config/session-model" || path == "/web/config/session-model/"
}

/// `^/web/config/om(/|$)`
pub fn is_om_config(path: &str) -> bool {
    under_prefix(path, "/web/config/om")
}

/// `^/api/memory(/|$)`
pub fn is_memory(path: &str) -> bool {
    under_prefix(path, "/api/memory")
}

fn under_prefix(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `decodeURIComponent` with its fallback: a segment that does not decode as UTF-8 percent-encoding
/// is returned as written.
pub fn decode_segment(segment: &str) -> String {
    decode_percent(segment).unwrap_or_else(|| segment.to_owned())
}

fn decode_percent(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text
                .get(index + 1..index + 3)
                .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A body field as the JS `bodyField` reads it: a non-empty string, else absent.
pub fn body_field(request: &Request<'_>, field: &str) -> Option<String> {
    body_value(request, field)?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// A body field of any type, when the body is an object that has it.
pub fn body_value<'a>(request: &Request<'a>, field: &str) -> Option<&'a Value> {
    request.body?.as_object()?.get(field)
}

fn query_field(request: &Request<'_>, field: &str) -> Option<String> {
    request
        .query
        .iter()
        .find(|(name, _)| name == field)
        .map(|(_, value)| value.clone())
        .filter(|value| !value.is_empty())
}

/// The value of `field` from the query or the body (a body only for non-GET requests).
pub fn query_or_body(request: &Request<'_>, field: &str) -> Named {
    let from_query = query_field(request, field);
    let from_body = if request.method == "GET" {
        None
    } else {
        body_field(request, field)
    };
    match (from_query, from_body) {
        (Some(query), Some(body)) if query != body => Named::Ambiguous,
        (Some(query), _) => Named::Value(query),
        (None, Some(body)) => Named::Value(body),
        (None, None) => Named::Absent,
    }
}

/// Whether the request switches the model a session's turns run on, or its thinking level.
pub fn switches_model(request: &Request<'_>) -> bool {
    let (method, path) = (request.method, request.path);
    if method == "POST" && is_switch_model(path) {
        return true;
    }
    if method == "PUT" && is_session_model(path) {
        return true;
    }
    if method != "PUT" || !is_set_state(path) {
        return false;
    }
    body_value(request, "state")
        .and_then(Value::as_object)
        .is_some_and(|state| state.contains_key("thinkingLevel"))
}

fn named_list(value: Named) -> Option<Option<String>> {
    match value {
        Named::Ambiguous => None,
        Named::Absent => Some(None),
        Named::Value(text) => Some(Some(text)),
    }
}

/// The sessions and resources the request addresses; `None` when a query and body field disagree.
pub fn addressed(request: &Request<'_>) -> Option<Addressed> {
    let path = request.path;
    if let Some(raw) = session_segment(path) {
        let target = if request.method == "POST" && is_set_resource(path) {
            body_field(request, "newResourceId")
        } else {
            None
        };
        return Some(Addressed {
            session_ids: vec![decode_segment(raw)],
            resource_ids: target.into_iter().collect(),
        });
    }
    if request.method == "POST" && is_create_session(path)
        || request.method == "PUT" && is_session_model(path)
    {
        let session = body_field(request, "sessionId");
        let resource = body_field(request, "resourceId");
        return Some(Addressed {
            session_ids: session.or_else(|| resource.clone()).into_iter().collect(),
            resource_ids: resource.into_iter().collect(),
        });
    }
    if is_om_config(path) {
        let session = named_list(query_or_body(request, "sessionId"))?;
        return Some(Addressed {
            session_ids: session.into_iter().collect(),
            resource_ids: Vec::new(),
        });
    }
    if is_memory(path) {
        let resource = named_list(query_or_body(request, "resourceId"))?;
        return Some(Addressed {
            session_ids: Vec::new(),
            resource_ids: resource.into_iter().collect(),
        });
    }
    Some(Addressed::default())
}
