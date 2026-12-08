//! Read-only pages of persisted Factory session messages. The caller must
//! authenticate the local principal and ensure no in-memory sessions are active.

use chrono::{DateTime, Local, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_js_text::js_number;
use super::factory_projects::is_uuid;

const LOCAL: &str = "local";

/// Largest integer JavaScript represents exactly; the original's pagination arithmetic is
/// double-precision, so larger page numbers or sizes are left to it.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub(super) enum Read {
    /// The session guard's `404 {"error":"Session not found"}`.
    Denied,
    /// The route's zod `400 {"error":"Invalid query parameters","issues":[…]}`.
    Invalid(Vec<Value>),
    /// The route's `404 {"error":"Thread not found"}`: the thread is missing or another
    /// resource owns it.
    ThreadNotFound,
    Native(Value),
    UseOriginal,
}

/// The query's parse: the page request, zod's issues, or a query this read does not model.
enum Parsed {
    Query(Query),
    Invalid(Vec<Value>),
    UseOriginal,
}

#[derive(sqlx::FromRow)]
struct Session {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Thread {
    resource_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: String,
    content: String,
    role: String,
    kind: Option<String>,
    created_at_z: Option<DateTime<Utc>>,
    created_at: NaiveDateTime,
    thread_id: String,
    resource_id: String,
    total: i64,
}

#[derive(Clone, Copy)]
enum PerPage {
    Count(u64),
    All,
}

struct Query {
    page: u64,
    per_page: PerPage,
    order: Order,
    /// The legacy `limit` reads the newest page and returns it oldest first.
    reverse: bool,
    unmodeled: bool,
}

#[derive(Clone, Copy)]
enum Order {
    Asc,
    Desc,
}

// `source_control_sessions` joined through its project repository to a connection on one of the
// configured integrations; the original's `getBySessionId` resolves the session the same way,
// and `session_id` is unique so at most one row matches.
const SESSION_SQL: &str = "SELECT s.org_id, s.user_id, s.visibility \
    FROM source_control_sessions s \
    JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid \
    JOIN factory_project_source_control_connections c ON c.id = pr.connection_id::uuid \
    WHERE s.session_id = $1 AND c.integration_id = ANY($2)";

const THREAD_SQL: &str = "SELECT \"resourceId\" AS resource_id FROM mastra_threads WHERE id = $1";

const PROJECT_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE id = $2::uuid AND org_id = $1)";

// `LIMIT NULL` is no limit, which is `perPage=false`. The scalar subquery is the same total
const PAGE_SQL_DESC: &str = "SELECT id, content::text AS content, role, type AS kind, \
    \"createdAt\" AS created_at, \"createdAtZ\" AS created_at_z, thread_id, \
    \"resourceId\" AS resource_id, \
    (SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2) AS total \
    FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2 \
    ORDER BY \"createdAt\" DESC, \"id\" DESC LIMIT $3 OFFSET $4";
const PAGE_SQL_ASC: &str = "SELECT id, content::text AS content, role, type AS kind, \
    \"createdAt\" AS created_at, \"createdAtZ\" AS created_at_z, thread_id, \
    \"resourceId\" AS resource_id, \
    (SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2) AS total \
    FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2 \
    ORDER BY \"createdAt\" ASC, \"id\" ASC LIMIT $3 OFFSET $4";

const COUNT_SQL: &str =
    "SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2";

pub(super) async fn get<'a>(
    pool: &PgPool,
    session_id: &str,
    thread_id: &str,
    query: impl Iterator<Item = (&'a str, &'a str)>,
    integrations: &[&str],
) -> Result<Read, sqlx::Error> {
    let query = match parse_query(query) {
        Parsed::Query(query) => query,
        Parsed::Invalid(issues) => return Ok(Read::Invalid(issues)),
        Parsed::UseOriginal => return Ok(Read::UseOriginal),
    };
    if session_row(pool, session_id, integrations)
        .await?
        .is_some_and(|session| !can_view(&session))
    {
        return Ok(Read::Denied);
    }
    // The session's resource: the thread sharing its id, else the session id itself.
    let resource = match thread_row(pool, session_id).await? {
        Some(Thread {
            resource_id: Some(resource),
        }) => resource,
        _ => session_id.to_owned(),
    };
    if resource.is_empty() {
        return Ok(Read::Denied);
    }
    if resource != session_id && !reaches_resource(pool, &resource, integrations).await? {
        return Ok(Read::Denied);
    }
    let Some(thread) = thread_row(pool, thread_id).await? else {
        return Ok(Read::ThreadNotFound);
    };
    // The original's guard: a thread owned by another non-empty resource is not found.
    if thread
        .resource_id
        .as_deref()
        .is_some_and(|owner| !owner.is_empty() && owner != resource)
    {
        return Ok(Read::ThreadNotFound);
    }
    if query.unmodeled {
        return Ok(Read::UseOriginal);
    }

    let (limit, offset) = match query.per_page {
        PerPage::Count(0) => {
            return Ok(Read::Native(page_json(Vec::new(), 0, &query, false)));
        }
        PerPage::Count(per_page) => match query.page.checked_mul(per_page) {
            Some(offset) if offset <= MAX_SAFE_INTEGER => (Some(per_page as i64), offset),
            _ => return Ok(Read::UseOriginal),
        },
        PerPage::All => (None, 0),
    };
    let page_sql = match query.order {
        Order::Desc => PAGE_SQL_DESC,
        Order::Asc => PAGE_SQL_ASC,
    };
    let rows = sqlx::query_as::<_, MessageRow>(page_sql)
        .bind(thread_id)
        .bind(&resource)
        .bind(limit)
        .bind(offset as i64)
        .fetch_all(pool)
        .await?;
    let total = match rows.first() {
        Some(row) => row.total as u64,
        None if offset == 0 => 0,
        None => {
            sqlx::query_scalar::<_, i64>(COUNT_SQL)
                .bind(thread_id)
                .bind(&resource)
                .fetch_one(pool)
                .await? as u64
        }
    };

    // SQL selects the page by createdAt; Mastra sorts that page by the effective wire
    // timestamp, then by id, in the query's direction.
    let mut dated = Vec::with_capacity(rows.len());
    for row in &rows {
        let (Some(created), Some(rank)) = (effective_created(row), id_rank(&row.id)) else {
            return Ok(Read::UseOriginal);
        };
        dated.push((created.timestamp_millis(), rank, created, row));
    }
    match query.order {
        Order::Desc => dated.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1))),
        Order::Asc => dated.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1))),
    }
    let mut messages = Vec::with_capacity(dated.len());
    for (_, _, created, row) in dated {
        let Some(content) = canonical_content(&row.content) else {
            return Ok(Read::UseOriginal);
        };
        messages.push(message_json(row, created, content));
    }
    if query.reverse {
        messages.reverse();
    }

    let has_more = match query.per_page {
        PerPage::Count(per_page) => offset + per_page < total,
        PerPage::All => false,
    };
    Ok(Read::Native(page_json(messages, total, &query, has_more)))
}

/// The body-addressed controller create's guard (`session-access.js` `addressed` with
/// `canReachSession` for the session and `canReachResource` for the resource). Each id is `None`
/// when absent or empty. `false` is the guard's `404 Session not found`.
pub(super) async fn create_reachable(
    pool: &PgPool,
    session_id: Option<&str>,
    resource_id: Option<&str>,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if let Some(session_id) = session_id {
        if session_row(pool, session_id, integrations)
            .await?
            .is_some_and(|session| !can_view(&session))
        {
            return Ok(false);
        }
        let resource = match thread_row(pool, session_id).await? {
            Some(Thread {
                resource_id: Some(resource),
            }) => resource,
            _ => session_id.to_owned(),
        };
        if resource != session_id && !reaches_resource(pool, &resource, integrations).await? {
            return Ok(false);
        }
    }
    match resource_id {
        Some(resource_id) => reaches_resource(pool, resource_id, integrations).await,
        None => Ok(true),
    }
}

/// The `@mastra/factory` credential policy's `Factory session ownership is unavailable.`: a
/// bearer-authenticated body-addressed create whose session id names no Factory source session
/// and no thread. A UUID id is a Factory project the policy can still resolve, so it is not
/// reported here.
pub(super) async fn create_ownership_unavailable(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if is_uuid(session_id) {
        return Ok(false);
    }
    Ok(session_row(pool, session_id, integrations).await?.is_none()
        && thread_row(pool, session_id).await?.is_none())
}

/// Query keys the route reads, parsed as zod parses them. `limit` is the deprecated page read
/// newest first and returned oldest first; `orderBy[field]` and `orderBy[direction]` choose the
/// page's sort. A plain `orderBy`, `include` or `filter` (JSON in the query string) is read by the
/// original after the guards, and so is any query that combines `limit` with another key: the
/// original's issues for those are not modeled here. Unknown keys and nested `filter` keys with two
/// or more brackets are stripped, as zod strips them; nested `include` keys are the original's.
fn parse_query<'a>(query: impl Iterator<Item = (&'a str, &'a str)>) -> Parsed {
    let mut session_scope = false;
    let mut page = None;
    let mut per_page_raw = None;
    let mut limit_raw = None;
    let mut order_field = None;
    let mut order_direction = None;
    let mut filter_raw = None;
    let mut unmodeled = false;
    for (key, value) in query {
        let base = key.split_once('[').map_or(key, |(base, _)| base);
        match key {
            "sessionScope" if !session_scope => session_scope = true,
            "page" if page.is_none() => page = Some(value),
            "perPage" if per_page_raw.is_none() => per_page_raw = Some(value),
            "limit" if limit_raw.is_none() => limit_raw = Some(value),
            "orderBy[field]" if order_field.is_none() => order_field = Some(value),
            "orderBy[direction]" if order_direction.is_none() => order_direction = Some(value),
            "filter" if filter_raw.is_none() => filter_raw = Some(value),
            "orderBy" | "include" | "filter" => unmodeled = true,
            _ if base == "filter" && key.matches('[').count() >= 2 => {}
            _ if matches!(base, "include" | "filter") => unmodeled = true,
            _ if matches!(base, "sessionScope" | "limit" | "orderBy" | "page" | "perPage") => {
                return Parsed::UseOriginal;
            }
            _ => {}
        }
    }
    // A plain filter that parses as JSON is the original's; text that does not parse reaches
    // zod's object check as a string.
    let filter_invalid = filter_raw.is_some_and(|raw| serde_json::from_str::<Value>(raw).is_err());
    if filter_raw.is_some() && !filter_invalid {
        unmodeled = true;
    }
    let combined = limit_raw.is_some()
        && (per_page_raw.is_some()
            || order_field.is_some()
            || order_direction.is_some()
            || filter_raw.is_some()
            || unmodeled);
    let mut issues = Vec::new();
    if session_scope {
        issues.push(issue(
            "sessionScope",
            "sessionScope was removed; address the session by sessionId",
        ));
    }
    let page = match page.map(|raw| int_query("page", raw, false)) {
        None => 0,
        Some(Ok(page)) => page,
        Some(Err(found)) => {
            issues.extend(found);
            0
        }
    };
    let per_page = match per_page_raw {
        None => PerPage::Count(40),
        Some("false") => PerPage::All,
        Some(raw) => match int_query("perPage", raw, true) {
            Ok(count) => PerPage::Count(count),
            Err(found) => {
                issues.extend(found);
                PerPage::Count(40)
            }
        },
    };
    let limit = match limit_raw.map(|raw| int_query("limit", raw, false)) {
        None => None,
        Some(Ok(count)) => Some(count),
        Some(Err(found)) => {
            issues.extend(found);
            None
        }
    };
    if order_field.is_some_and(|field| field != "createdAt") {
        issues.push(issue(
            "orderBy.field",
            "Invalid input: expected \"createdAt\"",
        ));
    }
    if order_direction.is_some_and(|direction| !matches!(direction, "ASC" | "DESC")) {
        issues.push(issue(
            "orderBy.direction",
            "Invalid option: expected one of \"ASC\"|\"DESC\"",
        ));
    }
    if filter_invalid {
        issues.push(issue("filter", "Invalid input: expected object, received string"));
    }
    if unmodeled && (combined || !issues.is_empty()) {
        return Parsed::UseOriginal;
    }
    if combined && issues.is_empty() {
        if per_page_raw.is_some() {
            issues.push(issue(
                "limit",
                "limit cannot be combined with perPage; use perPage instead",
            ));
        }
        if order_field.is_some() || order_direction.is_some() {
            issues.push(issue(
                "limit",
                "limit cannot be combined with orderBy; use perPage instead",
            ));
        }
    }
    if !issues.is_empty() {
        return Parsed::Invalid(issues);
    }
    let (per_page, order, reverse) = match limit {
        Some(count) => (PerPage::Count(count), Order::Desc, true),
        None => (
            per_page,
            if order_direction == Some("ASC") {
                Order::Asc
            } else {
                Order::Desc
            },
            false,
        ),
    };
    Parsed::Query(Query {
        page,
        per_page,
        order,
        reverse,
        unmodeled,
    })
}

/// zod's `coerce.number().int().min(0)` over one query value. `union` is perPage's
/// `false | int` union, whose failures all read as `Invalid input`; the out-of-range messages
/// are the same for both.
fn int_query(field: &str, raw: &str, union: bool) -> Result<u64, Vec<Value>> {
    let number = js_number(Some(raw));
    let type_error =
        |message: &'static str| vec![issue(field, if union { "Invalid input" } else { message })];
    if number.is_nan() {
        return Err(type_error("Invalid input: expected number, received NaN"));
    }
    if number.is_infinite() {
        return Err(type_error(if number > 0.0 {
            "Invalid input: expected number, received Infinity"
        } else {
            "Invalid input: expected number, received -Infinity"
        }));
    }
    if number.fract() != 0.0 {
        return Err(type_error("Invalid input: expected int, received number"));
    }
    let mut found = Vec::new();
    if number > MAX_SAFE_INTEGER as f64 {
        found.push(issue(
            field,
            "Too big: expected int to be <=9007199254740991",
        ));
    }
    if number < -(MAX_SAFE_INTEGER as f64) {
        found.push(issue(
            field,
            "Too small: expected int to be >=-9007199254740991",
        ));
    }
    if number < 0.0 {
        found.push(issue(field, "Too small: expected number to be >=0"));
    }
    if found.is_empty() {
        Ok(number as u64)
    } else {
        Err(found)
    }
}

fn issue(field: &str, message: &str) -> Value {
    json!({ "field": field, "message": message })
}

async fn thread_row(pool: &PgPool, id: &str) -> Result<Option<Thread>, sqlx::Error> {
    sqlx::query_as::<_, Thread>(THREAD_SQL)
        .bind(id)
        .fetch_optional(pool)
        .await
}

async fn session_row(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<Option<Session>, sqlx::Error> {
    sqlx::query_as::<_, Session>(SESSION_SQL)
        .bind(session_id)
        .bind(integrations)
        .fetch_optional(pool)
        .await
}

/// The original's `canViewSourceControlSession`: same organization, and the owner when private.
fn can_view(session: &Session) -> bool {
    session.org_id == LOCAL
        && (session.visibility.as_deref() != Some("private") || session.user_id == LOCAL)
}

/// The guard's `canReachResource`: the viewer's own user id, a session viewable by the viewer,
/// or a Factory project of the viewer's organization.
async fn reaches_resource(
    pool: &PgPool,
    resource: &str,
    integrations: &[&str],
) -> Result<bool, sqlx::Error> {
    if resource == LOCAL {
        return Ok(true);
    }
    if let Some(session) = session_row(pool, resource, integrations).await? {
        return Ok(can_view(&session));
    }
    if !is_uuid(resource) {
        return Ok(false);
    }
    sqlx::query_scalar::<_, bool>(PROJECT_SQL)
        .bind(LOCAL)
        .bind(resource)
        .fetch_one(pool)
        .await
}

/// Accept exactly the v2 single-text shape and retain its stored JSON key order.
fn canonical_content(raw: &str) -> Option<Value> {
    let Value::Object(map) = serde_json::from_str::<Value>(raw).ok()? else {
        return None;
    };
    if map.len() != 2 || map.get("format") != Some(&json!(2)) {
        return None;
    }
    let Some(Value::Array(parts)) = map.get("parts") else {
        return None;
    };
    let [Value::Object(part)] = parts.as_slice() else {
        return None;
    };
    if part.len() != 2 || part.get("type") != Some(&json!("text")) {
        return None;
    }
    part.get("text")?.as_str()?;
    Some(Value::Object(map))
}

/// The wire timestamp: `createdAtZ`, else the naive `createdAt` read as local time, which is
/// how the `pg` driver parses a `timestamp without time zone`.
fn effective_created(row: &MessageRow) -> Option<DateTime<Utc>> {
    row.created_at_z.or_else(|| {
        Local
            .from_local_datetime(&row.created_at)
            .earliest()
            .map(|at| at.with_timezone(&Utc))
    })
}

/// The original's `localeCompare` order for ids of `-`, digits and lowercase letters (ICU
/// primary order). `None` for any other id, which is left to the original.
fn id_rank(id: &str) -> Option<Vec<u8>> {
    id.chars()
        .map(|c| match c {
            '-' => Some(0),
            '0'..='9' => Some(1 + (c as u8 - b'0')),
            'a'..='z' => Some(11 + (c as u8 - b'a')),
            _ => None,
        })
        .collect()
}

fn message_json(row: &MessageRow, created: DateTime<Utc>, content: Value) -> Value {
    let mut message = json!({
        "id": row.id,
        "role": row.role,
        "content": content,
        "createdAt": created.to_rfc3339_opts(SecondsFormat::Millis, true),
        "threadId": row.thread_id,
        "resourceId": row.resource_id,
    });
    // The row parser keeps a type only when it is set and is not the v2 marker.
    if let Some(kind) = row
        .kind
        .as_deref()
        .filter(|kind| !kind.is_empty() && *kind != "v2")
    {
        message["type"] = json!(kind);
    }
    message
}

fn page_json(messages: Vec<Value>, total: u64, query: &Query, has_more: bool) -> Value {
    json!({
        "messages": messages,
        "total": total,
        "page": query.page,
        "perPage": match query.per_page {
            PerPage::Count(count) => json!(count),
            PerPage::All => json!(false),
        },
        "hasMore": has_more,
    })
}
