use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::threads::{Parameter, invalid_type, parameter};
use super::{controller_not_found, json_kind, native_json, plain_loopback_request};
use crate::units::{
    ProjectReads, QueryPairs,
    factory_js_text::js_number,
    factory_session_reads::{
        MAX_SAFE_INTEGER, MessageRow, PerPage, Query,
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
    filter: Option<MessagesFilter>,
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
    let filter = parse_filter(pairs, &mut issues);
    if limit.is_some() {
        for (field, present) in [
            ("perPage", per_page_present),
            ("orderBy", order_by_present),
            ("include", include_present),
            ("filter", filter.is_some()),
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
        filter,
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

fn parse_filter(pairs: &QueryPairs<'_>, issues: &mut Vec<Value>) -> Option<MessagesFilter> {
    let text = match parameter(pairs, "filter") {
        Parameter::Missing => return None,
        Parameter::Single(text) => text,
        Parameter::Repeated => {
            issues.push(json!({"field":"filter","message":"Invalid input"}));
            return None;
        }
    };
    let parsed = match serde_json::from_str::<Value>(&text) {
        Ok(value) => value,
        Err(_) => {
            issues.push(invalid_type("filter", "object", "string"));
            return None;
        }
    };
    let Value::Object(map) = &parsed else {
        issues.push(invalid_type("filter", "object", json_kind(&parsed)));
        return None;
    };
    let mut filter = MessagesFilter::default();
    if let Some(range_value) = map.get("dateRange") {
        let Value::Object(range_map) = range_value else {
            issues.push(invalid_type("filter.dateRange", "object", json_kind(range_value)));
            return None;
        };
        let mut range = DateRangeFilter::default();
        if let Some(start) = range_map.get("start") {
            match parse_bound_date(start) {
                Some(date) => range.start = Some(date),
                None => {
                    issues.push(json!({"field":"filter.dateRange.start","message":"Invalid input: expected date"}));
                    return None;
                }
            }
        }
        if let Some(end) = range_map.get("end") {
            match parse_bound_date(end) {
                Some(date) => range.end = Some(date),
                None => {
                    issues.push(json!({"field":"filter.dateRange.end","message":"Invalid input: expected date"}));
                    return None;
                }
            }
        }
        for (field, target) in [
            ("startExclusive", &mut range.start_exclusive),
            ("endExclusive", &mut range.end_exclusive),
        ] {
            if let Some(value) = range_map.get(field) {
                match value.as_bool() {
                    Some(flag) => *target = flag,
                    None => {
                        issues.push(invalid_type(
                            &format!("filter.dateRange.{field}"),
                            "boolean",
                            json_kind(value),
                        ));
                        return None;
                    }
                }
            }
        }
        filter.date_range = Some(range);
    }
    if let Some(roles) = map.get("roles") {
        let Value::Array(items) = roles else {
            issues.push(invalid_type("filter.roles", "array", json_kind(roles)));
            return None;
        };
        for item in items {
            if item.as_str().is_none() {
                issues.push(invalid_type("filter.roles", "array of strings", json_kind(item)));
                return None;
            }
        }
    }
    if let Some(metadata) = map.get("metadata") {
        let Value::Object(entries) = metadata else {
            issues.push(invalid_type("filter.metadata", "object", json_kind(metadata)));
            return None;
        };
        for (key, expected) in entries {
            if !valid_metadata_key(key) {
                issues.push(json!({"field":"filter.metadata","message":format!("Invalid metadata filter key \"{key}\".")}));
                return None;
            }
            match expected {
                Value::String(_) | Value::Bool(_) | Value::Null => {}
                Value::Number(number) if number.as_f64().is_some() => {}
                _ => {
                    issues.push(json!({"field":"filter.metadata","message":format!("Invalid metadata filter value for \"{key}\".")}));
                    return None;
                }
            }
            filter.metadata.push((key.clone(), expected.clone()));
        }
    }
    Some(filter)
}

#[derive(Debug, Default)]
struct MessagesFilter {
    date_range: Option<DateRangeFilter>,
    metadata: Vec<(String, Value)>,
}

#[derive(Debug, Default)]
struct DateRangeFilter {
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    start_exclusive: bool,
    end_exclusive: bool,
}

fn parse_bound_date(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(text) = value.as_str() {
        if let Ok(date) = DateTime::parse_from_rfc3339(text) {
            return Some(date.with_timezone(&Utc));
        }
        if let Ok(date) = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f") {
            return Some(date.and_utc());
        }
        if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            return Some(date.and_hms_opt(0, 0, 0)?.and_utc());
        }
        return None;
    }
    if let Some(millis) = value.as_f64() {
        return DateTime::from_timestamp_millis(millis as i64);
    }
    None
}

fn valid_metadata_key(key: &str) -> bool {
    if key.len() > 128 || matches!(key, "__proto__" | "prototype" | "constructor") {
        return false;
    }
    let mut chars = key.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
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
    let direction = query.direction.as_sql();
    let mut conditions = vec![
        r#"thread_id = $1"#.to_string(),
        r#""resourceId" = $2"#.to_string(),
    ];
    let mut date_binds: Vec<DateTime<Utc>> = Vec::new();
    let mut next_param = 3u32;
    if let Some(range) = query
        .filter
        .as_ref()
        .and_then(|filter| filter.date_range.as_ref())
    {
        if let Some(start) = range.start {
            let op = if range.start_exclusive { ">" } else { ">=" };
            conditions.push(format!(r#"COALESCE("createdAtZ", "createdAt") {op} ${next_param}"#));
            date_binds.push(start);
            next_param += 1;
        }
        if let Some(end) = range.end {
            let op = if range.end_exclusive { "<" } else { "<=" };
            conditions.push(format!(r#"COALESCE("createdAtZ", "createdAt") {op} ${next_param}"#));
            date_binds.push(end);
            next_param += 1;
        }
    }
    let where_sql = conditions.join(" AND ");
    let order_sql = format!(
        r#"ORDER BY date_trunc('milliseconds', COALESCE("createdAtZ", "createdAt" AT TIME ZONE current_setting('TimeZone'))) {direction} NULLS LAST,
                id COLLATE "C" {direction}"#
    );
    let metadata_pairs: &[(String, Value)] = query
        .filter
        .as_ref()
        .map(|filter| filter.metadata.as_slice())
        .unwrap_or_default();
    let mut meta_where = String::new();
    let mut meta_binds: Vec<String> = Vec::new();
    let mut scoped_sql = String::new();
    if !metadata_pairs.is_empty() {
        let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(pool)
            .await?;
        let parse_expr = if version >= 160_000 {
            "pg_input_is_valid(content, 'jsonb')"
        } else {
            r"content ~ '^\s*\{'"
        };
        scoped_sql = format!(
            r#"WITH scoped AS (
                SELECT id, content, role, type, "createdAtZ", "createdAt", thread_id, "resourceId",
                    CASE WHEN {parse_expr} THEN content::jsonb -> 'metadata' END AS meta
                FROM mastra_messages WHERE {where_sql}
            )"#
        );
        meta_where.push_str(r#"jsonb_typeof(meta) = 'object'"#);
        for (key, expected) in metadata_pairs {
            let kind = match expected {
                Value::String(_) => "string",
                Value::Bool(_) => "boolean",
                Value::Null => "null",
                _ => "number",
            };
            meta_where.push_str(&format!(
                r#" AND jsonb_typeof(meta -> '{key}') = '{kind}' AND meta -> '{key}' = ${next_param}::jsonb"#
            ));
            let text = match serde_json::to_string(expected) {
                Ok(text) => text,
                Err(error) => return Err(sqlx::Error::Decode(error.into())),
            };
            meta_binds.push(text);
            next_param += 1;
        }
    }
    let offset = match query.per_page {
        PerPage::All => 0u64,
        PerPage::Count(per_page) => match query.page.checked_mul(per_page) {
            Some(offset) if offset <= MAX_SAFE_INTEGER && per_page <= i64::MAX as u64 => offset,
            _ => {
                let total = count_filtered(
                    pool,
                    thread_id,
                    resource,
                    &where_sql,
                    &date_binds,
                    &meta_where,
                    &meta_binds,
                )
                .await?;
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
    if !metadata_pairs.is_empty() {
        let page_sql = match query.per_page {
            PerPage::All => format!(
                r#"{scoped_sql}
                SELECT id, content::text AS content, role, type AS kind, "createdAtZ" AS created_at_z,
                    "createdAt" AS created_at, thread_id, "resourceId" AS resource_id, count(*) OVER () AS total
                FROM scoped WHERE {meta_where}
                {order_sql}"#
            ),
            PerPage::Count(_) => format!(
                r#"{scoped_sql}
                SELECT id, content::text AS content, role, type AS kind, "createdAtZ" AS created_at_z,
                    "createdAt" AS created_at, thread_id, "resourceId" AS resource_id, count(*) OVER () AS total
                FROM scoped WHERE {meta_where}
                {order_sql} LIMIT ${next_param} OFFSET ${}"#,
                next_param + 1
            ),
        };
        let mut rows_query = sqlx::query_as::<_, MessageRow>(&page_sql)
            .bind(thread_id)
            .bind(resource);
        for bind in &date_binds {
            rows_query = rows_query.bind(bind);
        }
        for bind in &meta_binds {
            rows_query = rows_query.bind(bind);
        }
        if let PerPage::Count(per_page) = query.per_page {
            rows_query = rows_query.bind(per_page as i64).bind(offset as i64);
        }
        let rows = rows_query.fetch_all(pool).await?;
        let total = match rows.first() {
            Some(row) => row.total as u64,
            None if offset == 0 => 0,
            None => {
                let count_sql =
                    format!("{scoped_sql} SELECT COUNT(*) FROM scoped WHERE {meta_where}");
                let mut count_query = sqlx::query_scalar::<_, i64>(&count_sql)
                    .bind(thread_id)
                    .bind(resource);
                for bind in &date_binds {
                    count_query = count_query.bind(bind);
                }
                for bind in &meta_binds {
                    count_query = count_query.bind(bind);
                }
                count_query.fetch_one(pool).await? as u64
            }
        };
        let has_more = match query.per_page {
            PerPage::All => false,
            PerPage::Count(_) => offset + (rows.len() as u64) < total,
        };
        let mut messages = build_messages(rows)?;
        if query.reverse {
            messages.reverse();
        }
        return Ok(page_json(
            messages,
            total,
            &Query {
                page: query.page,
                per_page: query.per_page,
            },
            has_more,
        ));
    }
    let base_sql = format!(
        r#"SELECT id, content::text AS content, role, type AS kind, "createdAtZ" AS created_at_z,
            "createdAt" AS created_at, thread_id, "resourceId" AS resource_id, count(*) OVER () AS total
            FROM mastra_messages WHERE {where_sql}
            {order_sql}"#
    );
    let rows = match query.per_page {
        PerPage::All => {
            let mut rows_query = sqlx::query_as::<_, MessageRow>(&base_sql)
                .bind(thread_id)
                .bind(resource);
            for bind in &date_binds {
                rows_query = rows_query.bind(bind);
            }
            rows_query.fetch_all(pool).await?
        }
        PerPage::Count(per_page) => {
            let sql = format!("{base_sql} LIMIT ${next_param} OFFSET ${}", next_param + 1);
            let mut rows_query = sqlx::query_as::<_, MessageRow>(&sql)
                .bind(thread_id)
                .bind(resource);
            for bind in &date_binds {
                rows_query = rows_query.bind(bind);
            }
            rows_query
                .bind(per_page as i64)
                .bind(offset as i64)
                .fetch_all(pool)
                .await?
        }
    };
    let total = match rows.first() {
        Some(row) => row.total as u64,
        None if offset == 0 => 0,
        None => count_filtered(pool, thread_id, resource, &where_sql, &date_binds, &meta_where, &meta_binds).await?,
    };
    let mut messages = build_messages(rows)?;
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

async fn count_filtered(
    pool: &PgPool,
    thread_id: &str,
    resource: &str,
    where_sql: &str,
    date_binds: &[DateTime<Utc>],
    meta_where: &str,
    meta_binds: &[String],
) -> Result<u64, sqlx::Error> {
    let sql = if meta_where.is_empty() {
        format!("SELECT COUNT(*) FROM mastra_messages WHERE {where_sql}")
    } else {
        format!("SELECT COUNT(*) FROM mastra_messages WHERE {where_sql} AND {meta_where}")
    };
    let mut query = sqlx::query_scalar::<_, i64>(&sql)
        .bind(thread_id)
        .bind(resource);
    for bind in date_binds {
        query = query.bind(bind);
    }
    for bind in meta_binds {
        query = query.bind(bind);
    }
    Ok(query.fetch_one(pool).await? as u64)
}

fn build_messages(rows: Vec<MessageRow>) -> Result<Vec<Value>, sqlx::Error> {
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
    Ok(messages)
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
                        filter: None,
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

    #[tokio::test]
    async fn mounted_filter_pins_roles_noop_date_range_and_later_page()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        use tower::ServiceExt;

        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage =
            crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let pool = storage.pool.clone();
        let session_id = "mtf-session";
        let thread_id = "mtf-thread";
        // No session/thread row for session_id, so resource falls back to session_id and
        // reaches_resource is skipped (resource == session_id).
        let resource = session_id;

        sqlx::query(
            r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               VALUES ($1, $2, 'filter fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#,
        )
        .bind(thread_id)
        .bind(resource)
        .execute(&pool)
        .await?;

        let rows = [
            ("m1", "user", r#"{"metadata":{"channel":"email"}}"#, "2026-03-01T00:00:01.000Z"),
            ("m2", "assistant", r#"{"metadata":{"channel":"email"}}"#, "2026-03-01T00:00:01.000Z"),
            ("m3", "user", r#"{"metadata":{"channel":"sms"}}"#, "2026-03-01T00:00:01.000Z"),
            ("m4", "assistant", r#"{"metadata":{"channel":"sms"}}"#, "2026-03-01T00:00:02.000Z"),
        ];
        for (id, role, content, created) in rows {
            sqlx::query(
                r#"INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
                   VALUES ($1, $2, $3, $4, 'v2', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $6)"#,
            )
            .bind(id)
            .bind(thread_id)
            .bind(content)
            .bind(role)
            .bind(created)
            .bind(resource)
            .execute(&pool)
            .await?;
        }

        let (_stop, stopped) = tokio::sync::watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
        let router = crate::units::router(
            storage,
            std::sync::Arc::default(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
            crate::units::Original::Disabled,
            runtime,
        );
        let base =
            format!("/api/agent-controller/code/sessions/{session_id}/threads/{thread_id}/messages");
        let get = |query: &str| {
            let router = router.clone();
            let uri = format!("{base}?{query}");
            async move {
                let request = axum::http::Request::builder()
                    .method(axum::http::Method::GET)
                    .uri(uri)
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .body(axum::body::Body::empty())?;
                let response = router.oneshot(request).await?;
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), 65_536).await?;
                let value: Value = serde_json::from_slice(&bytes)?;
                Ok::<(axum::http::StatusCode, Value), Box<dyn std::error::Error + Send + Sync>>(
                    (status, value),
                )
            }
        };
        let ids = |body: &Value| -> Vec<String> {
            body["messages"]
                .as_array()
                .expect("messages array")
                .iter()
                .map(|message| message["id"].as_str().expect("id").to_owned())
                .collect()
        };

        let (status, body) = get("filter=%7B%22roles%22%3A%5B%22assistant%22%5D%7D").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 4);
        assert_eq!(ids(&body), vec!["m4", "m3", "m2", "m1"]);

        let (status, body) = get("perPage=2&page=1").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 4);
        assert_eq!(ids(&body), vec!["m2", "m1"]);
        assert_eq!(body["hasMore"], false);

        let (status, body) = get(
            "filter=%7B%22dateRange%22%3A%7B%22start%22%3A%222026-03-01T00%3A00%3A01.500Z%22%7D%7D",
        )
        .await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 1);
        assert_eq!(ids(&body), vec!["m4"]);

        let (status, body) = get(
            "filter=%7B%22metadata%22%3A%7B%22channel%22%3A%22email%22%7D%7D",
        )
        .await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 2);
        assert_eq!(ids(&body), vec!["m2", "m1"]);
        assert_eq!(body["hasMore"], false);

        sqlx::query(
            r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               VALUES ($1, $2, 'meta fixture', '{}'::jsonb, NOW(), NOW(), NOW(), NOW())"#,
        )
        .bind("mtf-meta-thread")
        .bind(resource)
        .execute(&pool)
        .await?;
        let meta_rows = [
            ("n1", "user", r#"{"metadata":{"n":1}}"#, "2026-03-01T00:00:03.000Z"),
            ("n2", "assistant", r#"{"metadata":{"n":1.0}}"#, "2026-03-01T00:00:04.000Z"),
            ("n3", "user", r#"{"metadata":{"n":"1"}}"#, "2026-03-01T00:00:05.000Z"),
            ("n4", "user", r#"{"metadata":{"other":1}}"#, "2026-03-01T00:00:06.000Z"),
            ("n5", "system", r#"{"metadata":{"n":1}}"#, "2026-03-01T00:00:07.000Z"),
            ("n6", "user", r#"{"metadata":null}"#, "2026-03-01T00:00:08.000Z"),
            ("n7", "user", "plain legacy text", "2026-03-01T00:00:09.000Z"),
        ];
        for (id, role, content, created) in meta_rows {
            sqlx::query(
                r#"INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
                   VALUES ($1, $2, $3, $4, 'v2', $5::timestamptz AT TIME ZONE 'UTC', $5::timestamptz, $6)"#,
            )
            .bind(id)
            .bind("mtf-meta-thread")
            .bind(content)
            .bind(role)
            .bind(created)
            .bind(resource)
            .execute(&pool)
            .await?;
        }
        let meta_base =
            format!("/api/agent-controller/code/sessions/{session_id}/threads/mtf-meta-thread/messages");
        let get_meta = |query: &str| {
            let router = router.clone();
            let uri = format!("{meta_base}?{query}");
            async move {
                let request = axum::http::Request::builder()
                    .method(axum::http::Method::GET)
                    .uri(uri)
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .body(axum::body::Body::empty())?;
                let response = router.oneshot(request).await?;
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), 65_536).await?;
                let value: Value = serde_json::from_slice(&bytes)?;
                Ok::<(axum::http::StatusCode, Value), Box<dyn std::error::Error + Send + Sync>>(
                    (status, value),
                )
            }
        };
        let meta_ids = |body: &Value| -> Vec<String> {
            body["messages"]
                .as_array()
                .expect("messages array")
                .iter()
                .map(|message| message["id"].as_str().expect("id").to_owned())
                .collect()
        };
        let (status, body) = get_meta("filter=%7B%22metadata%22%3A%7B%22n%22%3A1%7D%7D").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 3);
        assert_eq!(meta_ids(&body), vec!["n2", "n1"]);
        assert_eq!(body["hasMore"], false);
        let (status, body) = get_meta("filter=%7B%22metadata%22%3A%7B%22n%22%3A1.0%7D%7D").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 3);
        let (status, body) = get_meta("filter=%7B%22metadata%22%3A%7B%22n%22%3A%221%22%7D%7D").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 1);
        assert_eq!(meta_ids(&body), vec!["n3"]);
        let (status, body) = get_meta("filter=%7B%22metadata%22%3A%7B%22n%22%3Anull%7D%7D").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 0);
        assert_eq!(meta_ids(&body), Vec::<String>::new());
        let (status, body) = get_meta("filter=%7B%22metadata%22%3A%7B%22zzz%22%3A1%7D%7D").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 0);
        let (status, body) = get_meta("perPage=1&page=2").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 3);
        assert_eq!(meta_ids(&body), vec!["n1"]);
        let (status, body) = get_meta("perPage=1&page=3").await?;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["total"], 3);
        assert_eq!(meta_ids(&body), Vec::<String>::new());
        assert_eq!(body["hasMore"], false);

        Ok(())
    }
}
