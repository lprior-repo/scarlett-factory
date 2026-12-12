use std::borrow::Cow;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    Original, controller_not_found, json_kind, native_json, original, plain_loopback_request,
};
use crate::units::{
    ProjectReads, QueryPairs,
    factory_js_text::js_number,
    factory_session_reads::{
        COUNT_SQL, MAX_SAFE_INTEGER, MessageRow, PerPage, Query, canonical_content,
        guarded_session_resource_with_live, message_json, page_json, thread_row,
    },
    hono_decode_component, hono_query_pairs,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Asc,
    Desc,
}

impl Direction {
    fn as_sql(self) -> &'static str {
        match self {
            Direction::Asc => "ASC",
            Direction::Desc => "DESC",
        }
    }
}

enum Outcome {
    Native(Value),
    Delegate,
}

struct MessagesQuery {
    page: u64,
    per_page: PerPage,
    direction: Direction,
    reverse: bool,
    include_delegate: bool,
    filter_delegate: bool,
}

#[derive(Default)]
enum Parameter<'a> {
    #[default]
    Missing,
    Single(Cow<'a, str>),
    Repeated,
}

fn safe_key(key: &str) -> bool {
    !matches!(key, "__proto__" | "prototype" | "constructor")
}

fn parameter<'q>(pairs: &'q QueryPairs<'_>, name: &str) -> Parameter<'q> {
    let mut exact = pairs.iter().filter(|(key, _)| key == name);
    if let Some((_, value)) = exact.next() {
        return if exact.next().is_none() {
            Parameter::Single(Cow::Borrowed(value.as_ref()))
        } else {
            Parameter::Repeated
        };
    }
    let mut children = Map::new();
    for (key, value) in pairs {
        let Some(child) = key
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('['))
            .and_then(|rest| rest.strip_suffix(']'))
        else {
            continue;
        };
        if !child.is_empty()
            && !child.contains(']')
            && safe_key(child)
            && !children.contains_key(child)
        {
            children.insert(child.to_owned(), Value::String(value.to_string()));
        }
    }
    if children.is_empty() {
        Parameter::Missing
    } else {
        Parameter::Single(Cow::Owned(Value::Object(children).to_string()))
    }
}

fn invalid_type(field: &str, expected: &str, received: &str) -> Value {
    json!({"field":field,"message":format!("Invalid input: expected {expected}, received {received}")})
}

fn parse_query(pairs: &QueryPairs<'_>) -> Result<MessagesQuery, Vec<Value>> {
    let mut issues = Vec::new();
    if !matches!(parameter(pairs, "sessionScope"), Parameter::Missing) {
        issues.push(json!({"field":"sessionScope","message":"sessionScope was removed; address the session by sessionId"}));
    }
    let limit = pagination_number(pairs, "limit", &mut issues);
    let page = pagination_number(pairs, "page", &mut issues);
    let (per_page, per_page_present) = parse_per_page(pairs, &mut issues);
    let (order_by_direction, order_by_present) = parse_order_by(pairs, &mut issues);
    let (include_present, include_delegate) = parse_include(pairs, &mut issues);
    let (filter_present, filter_delegate) = parse_filter(pairs, &mut issues);
    if limit.is_some() {
        for (field, present) in [
            ("perPage", per_page_present),
            ("orderBy", order_by_present),
            ("include", include_present),
            ("filter", filter_present),
        ] {
            if present {
                issues.push(json!({"field":"limit","message":format!("limit cannot be combined with {field}; use perPage instead")}));
            }
        }
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    let (per_page, direction, reverse) = if let Some(limit) = limit {
        (PerPage::Count(limit), Direction::Desc, true)
    } else {
        let direction = if order_by_present {
            order_by_direction.unwrap_or(Direction::Asc)
        } else {
            Direction::Desc
        };
        (per_page.unwrap_or(PerPage::Count(40)), direction, false)
    };
    Ok(MessagesQuery {
        page: page.unwrap_or(0),
        per_page,
        direction,
        reverse,
        include_delegate,
        filter_delegate,
    })
}

fn pagination_number(pairs: &QueryPairs<'_>, field: &str, issues: &mut Vec<Value>) -> Option<u64> {
    let number = match parameter(pairs, field) {
        Parameter::Missing => return None,
        Parameter::Single(text) => js_number(Some(&text)),
        Parameter::Repeated => f64::NAN,
    };
    if number.is_nan() {
        issues.push(invalid_type(field, "number", "NaN"));
        return None;
    }
    if !number.is_finite() {
        let received = if number.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        };
        issues.push(invalid_type(field, "number", received));
        return None;
    }
    if number.fract() != 0.0 {
        issues.push(invalid_type(field, "int", "number"));
        return None;
    }
    if number < 0.0 {
        issues
            .push(json!({"field":field,"message":format!("Too small: expected number to be >=0")}));
        return None;
    }
    Some(number as u64)
}

fn parse_per_page(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> (Option<PerPage>, bool) {
    let text = match parameter(pairs, "perPage") {
        Parameter::Missing => return (None, false),
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"perPage","message":"Invalid input"}));
            return (None, true);
        }
    };
    if text == "false" {
        return (Some(PerPage::All), true);
    }
    let number = js_number(Some(&text));
    if number.is_nan() || !number.is_finite() || number.fract() != 0.0 || number < 0.0 {
        issues.push(json!({"field":"perPage","message":"Invalid input"}));
        return (None, true);
    }
    (Some(PerPage::Count(number as u64)), true)
}

fn parse_order_by(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> (Option<Direction>, bool) {
    let text = match parameter(pairs, "orderBy") {
        Parameter::Missing => return (None, false),
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"orderBy","message":"Invalid input"}));
            return (None, true);
        }
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
        return (None, false);
    };
    let Value::Object(map) = &parsed else {
        issues.push(invalid_type("orderBy", "object", json_kind(&parsed)));
        return (None, true);
    };
    let mut direction = None;
    if let Some(field) = map.get("field")
        && field.as_str() != Some("createdAt")
    {
        issues.push(
            json!({"field":"orderBy.field","message":"Invalid input: expected \"createdAt\""}),
        );
    }
    if let Some(value) = map.get("direction") {
        match value.as_str() {
            Some("ASC") => direction = Some(Direction::Asc),
            Some("DESC") => direction = Some(Direction::Desc),
            _ => issues.push(json!({"field":"orderBy.direction","message":"Invalid option: expected one of \"ASC\"|\"DESC\""})),
        }
    }
    (direction, true)
}

fn parse_include(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> (bool, bool) {
    let text = match parameter(pairs, "include") {
        Parameter::Missing => return (false, false),
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"include","message":"Invalid input"}));
            return (true, false);
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(items)) => (true, !items.is_empty()),
        Ok(value) => {
            issues.push(invalid_type("include", "array", json_kind(&value)));
            (true, false)
        }
        Err(_) => {
            issues.push(invalid_type("include", "array", "string"));
            (true, false)
        }
    }
}

fn parse_filter(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> (bool, bool) {
    let text = match parameter(pairs, "filter") {
        Parameter::Missing => return (false, false),
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"filter","message":"Invalid input"}));
            return (true, false);
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => (true, !map.is_empty()),
        Ok(value) => {
            issues.push(invalid_type("filter", "object", json_kind(&value)));
            (true, false)
        }
        Err(_) => {
            issues.push(invalid_type("filter", "object", "string"));
            (true, false)
        }
    }
}

async fn list(
    pool: &PgPool,
    thread_id: &str,
    resource: &str,
    query: &MessagesQuery,
) -> Result<Outcome, sqlx::Error> {
    if let PerPage::Count(0) = query.per_page {
        return Ok(Outcome::Native(page_json(
            Vec::new(),
            0,
            &Query {
                page: query.page,
                per_page: query.per_page,
            },
            false,
        )));
    }
    let offset = match query.per_page {
        PerPage::All => 0u64,
        PerPage::Count(per_page) => match query.page.checked_mul(per_page) {
            Some(offset) if offset <= MAX_SAFE_INTEGER => offset,
            _ => return Ok(Outcome::Delegate),
        },
    };
    let direction = query.direction.as_sql();
    let base_sql = format!(
        "SELECT id, content::text AS content, role, type AS kind, \"createdAtZ\" AS created_at_z, \"createdAt\" AS created_at, thread_id, \"resourceId\" AS resource_id, (SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2) AS total FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2 ORDER BY \"createdAt\" {direction}, \"id\" {direction}"
    );
    let rows = match query.per_page {
        PerPage::All => {
            sqlx::query_as::<_, MessageRow>(&base_sql)
                .bind(thread_id)
                .bind(resource)
                .fetch_all(pool)
                .await?
        }
        PerPage::Count(per_page) => {
            let sql = format!("{base_sql} LIMIT $3 OFFSET $4");
            sqlx::query_as::<_, MessageRow>(&sql)
                .bind(thread_id)
                .bind(resource)
                .bind(per_page as i64)
                .bind(offset as i64)
                .fetch_all(pool)
                .await?
        }
    };
    let total = match rows.first() {
        Some(row) => row.total as u64,
        None if offset == 0 => 0,
        None => {
            sqlx::query_scalar::<_, i64>(COUNT_SQL)
                .bind(thread_id)
                .bind(resource)
                .fetch_one(pool)
                .await? as u64
        }
    };
    let mut rows: Vec<MessageRow> = rows
        .into_iter()
        .filter(|row| row.role != "system")
        .collect();
    rows.sort_unstable_by(|a, b| {
        let am = a
            .created_at_z
            .map(|at| at.timestamp_millis())
            .unwrap_or(i64::MIN);
        let bm = b
            .created_at_z
            .map(|at| at.timestamp_millis())
            .unwrap_or(i64::MIN);
        match query.direction {
            Direction::Asc => am.cmp(&bm),
            Direction::Desc => bm.cmp(&am),
        }
    });
    let mut messages = Vec::with_capacity(rows.len());
    let mut previous: Option<i64> = None;
    for row in &rows {
        let Some(created) = row.created_at_z else {
            return Ok(Outcome::Delegate);
        };
        let millis = created.timestamp_millis();
        if previous == Some(millis)
            || !matches!(row.role.as_str(), "user" | "assistant" | "tool" | "signal")
        {
            return Ok(Outcome::Delegate);
        }
        previous = Some(millis);
        let Some(content) = canonical_content(&row.content) else {
            return Ok(Outcome::Delegate);
        };
        messages.push(message_json(row, created, content));
    }
    if query.reverse {
        messages.reverse();
    }
    let has_more = match query.per_page {
        PerPage::All => false,
        PerPage::Count(per_page) => !(messages.len() as u64 >= total) && offset + per_page < total,
    };
    Ok(Outcome::Native(page_json(
        messages,
        total,
        &Query {
            page: query.page,
            per_page: query.per_page,
        },
        has_more,
    )))
}

fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn thread_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Thread not found"}),
        headers,
    )
}

fn storage_error(error: sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native controller thread messages failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error listing controller thread messages"}),
        headers,
    )
}

pub(super) async fn handle(
    original_state: Original,
    storage: ProjectReads,
    registry: &super::Registry,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    let headers = request.headers().clone();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    let thread_id = hono_decode_component(thread_id);
    let integrations = if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    };
    let live_resource = if controller_id == "code" {
        registry.resource_for(&session_id).await
    } else {
        None
    };
    let pairs = hono_query_pairs(&request);
    let query = match parse_query(&pairs) {
        Ok(query) => query,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":issues}),
                &headers,
            );
        }
    };
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            &headers,
        );
    }
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => return session_not_found(&headers),
        Err(error) => return storage_error(error, &headers),
    };
    let thread = match thread_row(&storage.pool, &thread_id).await {
        Ok(Some(thread)) => thread,
        Ok(None) => return thread_not_found(&headers),
        Err(error) => return storage_error(error, &headers),
    };
    if thread
        .resource_id
        .as_deref()
        .is_some_and(|owner| owner != resource)
    {
        return thread_not_found(&headers);
    }
    if query.include_delegate || query.filter_delegate {
        return original::proxy(State(original_state), request).await;
    }
    match list(&storage.pool, &thread_id, &resource, &query).await {
        Ok(Outcome::Native(body)) => native_json(StatusCode::OK, body, &headers),
        Ok(Outcome::Delegate) => original::proxy(State(original_state), request).await,
        Err(error) => storage_error(error, &headers),
    }
}
