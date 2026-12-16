use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::threads::{Parameter, invalid_type, parameter};
use super::{controller_not_found, json_kind, native_json, plain_loopback_request};
use crate::units::{
    ProjectReads, QueryPairs,
    factory_js_text::js_number,
    factory_session_reads::{
        COUNT_SQL, MAX_SAFE_INTEGER, MessageRow, PerPage, Query,
        guarded_session_resource_with_live, message_json_typed, message_time, page_json,
        thread_row, transcript_content,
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

struct MessagesQuery {
    page: u64,
    per_page: PerPage,
    direction: Direction,
    reverse: bool,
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
    let include_present = parse_include(pairs, &mut issues);
    let filter_present = parse_filter(pairs, &mut issues);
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

fn parse_include(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> bool {
    let text = match parameter(pairs, "include") {
        Parameter::Missing => return false,
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"include","message":"Invalid input"}));
            return true;
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(_)) => true,
        Ok(value) => {
            issues.push(invalid_type("include", "array", json_kind(&value)));
            true
        }
        Err(_) => {
            issues.push(invalid_type("include", "array", "string"));
            true
        }
    }
}

fn parse_filter(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> bool {
    let text = match parameter(pairs, "filter") {
        Parameter::Missing => return false,
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"filter","message":"Invalid input"}));
            return true;
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(_)) => true,
        Ok(value) => {
            issues.push(invalid_type("filter", "object", json_kind(&value)));
            true
        }
        Err(_) => {
            issues.push(invalid_type("filter", "object", "string"));
            true
        }
    }
}

async fn list(
    pool: &PgPool,
    thread_id: &str,
    resource: &str,
    query: &MessagesQuery,
) -> Result<Value, sqlx::Error> {
    if let PerPage::Count(0) = query.per_page {
        return Ok(page_json(
            Vec::new(),
            0,
            &Query {
                page: query.page,
                per_page: query.per_page,
            },
            false,
        ));
    }
    let offset = match query.per_page {
        PerPage::All => 0u64,
        PerPage::Count(per_page) => match query.page.checked_mul(per_page) {
            Some(offset) if offset <= MAX_SAFE_INTEGER && per_page <= i64::MAX as u64 => offset,
            _ => {
                let total = sqlx::query_scalar::<_, i64>(COUNT_SQL)
                    .bind(thread_id)
                    .bind(resource)
                    .fetch_one(pool)
                    .await? as u64;
                return Ok(page_json(
                    Vec::new(),
                    total,
                    &Query {
                        page: query.page,
                        per_page: query.per_page,
                    },
                    false,
                ));
            }
        },
    };
    let direction = query.direction.as_sql();
    let base_sql = format!(
        r#"SELECT id, content::text AS content, role, type AS kind, "createdAtZ" AS created_at_z,
            "createdAt" AS created_at, thread_id, "resourceId" AS resource_id, count(*) OVER () AS total
            FROM mastra_messages WHERE thread_id = $1 AND "resourceId" = $2
            ORDER BY date_trunc('milliseconds', COALESCE("createdAtZ", "createdAt" AT TIME ZONE current_setting('TimeZone'))) {direction} NULLS LAST,
                id COLLATE "C" {direction}"#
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
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows.iter().filter(|row| row.role != "system") {
        let created = message_time(row).unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let (content, typed) = transcript_content(&row.content).unwrap_or_else(|| {
            let fallback = serde_json::from_str::<Value>(&row.content).unwrap_or_else(|_| {
                json!({
                    "format": 2,
                    "parts": [{"type": "text", "text": row.content}],
                    "content": row.content,
                })
            });
            (fallback, false)
        });
        messages.push(message_json_typed(row, created, content, typed));
    }
    if query.reverse {
        messages.reverse();
    }
    let has_more = match query.per_page {
        PerPage::All => false,
        PerPage::Count(per_page) => !(messages.len() as u64 >= total) && offset + per_page < total,
    };
    Ok(page_json(
        messages,
        total,
        &Query {
            page: query.page,
            per_page: query.per_page,
        },
        has_more,
    ))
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
    storage: ProjectReads,
    registry: &super::Registry,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    request: Request,
) -> Response {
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
    let integrations = storage.integrations;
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
    match list(&storage.pool, &thread_id, &resource, &query).await {
        Ok(body) => native_json(StatusCode::OK, body, &headers),
        Err(error) => storage_error(error, &headers),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_db_rs::{ReplayDb, ToolPaths};

    #[tokio::test]
    async fn offset_pages_and_widened_prefix_use_the_same_timestamp_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        db.apply(r#"
            CREATE TABLE mastra_messages (id text PRIMARY KEY, thread_id text, content text, role text, type text,
                "createdAt" timestamp NOT NULL, "createdAtZ" timestamptz, "resourceId" text);
            INSERT INTO mastra_messages VALUES
            ('a','thread','first','user','text','2026-01-02','2026-01-01T00:00:00Z','resource'),
            ('b','thread','second','assistant','text','2026-01-01','2026-01-02T00:00:00Z','resource'),
            ('c','thread','legacy','user','text','2026-01-03',NULL,'resource'),
            ('private','thread','peer','user','text','2026-01-04',NULL,'peer');
        "#).await?;
        let pool = PgPool::connect(&db.url()).await?;
        let read = |page, count| {
            let pool = &pool;
            async move {
                list(
                    pool,
                    "thread",
                    "resource",
                    &MessagesQuery {
                        page,
                        per_page: PerPage::Count(count),
                        direction: Direction::Desc,
                        reverse: false,
                    },
                )
                .await
            }
        };
        let all = read(0, 3).await?;
        assert_eq!(all["messages"][0]["id"], "c");
        assert_eq!(all["messages"][1]["id"], "b");
        assert_eq!(all["messages"][2]["id"], "a");
        assert_eq!(all["hasMore"], false);
        for page in 0..3 {
            let single = read(page, 1).await?;
            assert_eq!(single["messages"], json!([all["messages"][page as usize]]));
            assert_eq!(single["hasMore"], page < 2);
        }
        Ok(())
    }
}
