//! Read-only pages of persisted Factory session messages. The caller must
//! authenticate the local principal and ensure no in-memory sessions are active.

use std::cmp::{Ordering, Reverse};
use chrono::{DateTime, Local, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use super::factory_projects::is_uuid;

const LOCAL: &str = "local";

/// Largest integer JavaScript represents exactly; the original's pagination arithmetic is
/// double-precision, so larger page numbers or sizes are left to it.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub(super) enum Read {
    /// The session guard's `404 {"error":"Session not found"}`.
    Denied,
    /// The route's `404 {"error":"Thread not found"}`: the thread is missing or another
    /// resource owns it.
    ThreadNotFound,
    Native(Value),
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
    created_at: NaiveDateTime,
    created_at_z: Option<DateTime<Utc>>,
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
// Mastra's `#fetchMessagePage` reads, in the same statement and snapshot as the page.
const PAGE_SQL: &str = "SELECT id, content::text AS content, role, type AS kind, \
    \"createdAt\" AS created_at, \"createdAtZ\" AS created_at_z, thread_id, \"resourceId\" AS resource_id, \
    (SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2) AS total \
    FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2 \
    ORDER BY \"createdAt\" DESC, \"id\" DESC LIMIT $3 OFFSET $4";

const COUNT_SQL: &str =
    "SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND \"resourceId\" = $2";

pub(super) async fn get<'a>(
    pool: &PgPool,
    session_id: &str,
    thread_id: &str,
    query: impl Iterator<Item = (&'a str, &'a str)>,
    integrations: &[&str],
) -> Result<Read, sqlx::Error> {
    let Some(query) = parse_query(query) else {
        return Ok(Read::UseOriginal);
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
    if thread
        .resource_id
        .as_deref()
        .is_some_and(|owner| owner != resource)
    {
        return Ok(Read::ThreadNotFound);
    }

    let (limit, offset) = match query.per_page {
        PerPage::Count(0) => {
            return Ok(Read::Native(page_json(Vec::new(), 0, &query, false)));
        }
        PerPage::Count(per_page) => (
            Some(per_page as i64),
            u128::from(query.page) * u128::from(per_page),
        ),
        PerPage::All => (None, 0),
    };
    // Past the safe range the original's offset selects no row, and it skips the page query.
    let mut rows = if offset > u128::from(MAX_SAFE_INTEGER) {
        Vec::new()
    } else {
        sqlx::query_as::<_, MessageRow>(PAGE_SQL)
            .bind(thread_id)
            .bind(&resource)
            .bind(limit)
            .bind(offset as i64)
            .fetch_all(pool)
            .await?
    };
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

    // The system role counts toward the page and total, but its rows are not messages.
    rows.retain(|row| row.role != "system");
    let mut stamped = Vec::with_capacity(rows.len());
    for row in rows {
        if !matches!(row.role.as_str(), "user" | "assistant" | "tool") {
            return Ok(Read::UseOriginal);
        }
        let Some(created) = effective_time(&row) else {
            return Ok(Read::UseOriginal);
        };
        stamped.push((created, row));
    }
    // SQL selects the page by createdAt; Mastra sorts the selected page by the effective wire
    // timestamp, then by id with the locale-sensitive comparison.
    stamped.sort_by_key(|(created, _)| Reverse(created.timestamp_millis()));
    for group in stamped.chunk_by_mut(|a, b| a.0.timestamp_millis() == b.0.timestamp_millis()) {
        if group.len() > 1 {
            if !group.iter().all(|(_, row)| collatable(&row.id)) {
                return Ok(Read::UseOriginal);
            }
            group.sort_by(|(_, a), (_, b)| collate(&b.id, &a.id));
        }
    }

    let mut messages = Vec::with_capacity(stamped.len());
    for (created, row) in &stamped {
        let Some((content, typed)) = canonical_content(&row.content) else {
            return Ok(Read::UseOriginal);
        };
        let kind = if typed { row.kind.as_deref() } else { None };
        messages.push(message_json(row, *created, content, kind));
    }

    let has_more = match query.per_page {
        PerPage::Count(per_page) => offset + u128::from(per_page) < u128::from(total),
        PerPage::All => false,
    };
    Ok(Read::Native(page_json(messages, total, &query, has_more)))
}

/// Query keys the route reads. `None` for the keys its schema rejects, for duplicated keys,
/// and for values that are not plain digits (zod coerces `""` and similar, which is left
/// to the original). Unknown keys are ignored, as zod strips them.
fn parse_query<'a>(query: impl Iterator<Item = (&'a str, &'a str)>) -> Option<Query> {
    let mut page = None;
    let mut per_page = None;
    for (key, value) in query {
        if let Some((base, _)) = key.split_once('[')
            && matches!(
                base,
                "sessionScope" | "limit" | "orderBy" | "include" | "filter" | "page" | "perPage"
            )
        {
            return None;
        }
        match key {
            "page" if page.is_none() => page = Some(digits(value)?),
            "perPage" if per_page.is_none() => {
                per_page = Some(if value == "false" {
                    PerPage::All
                } else {
                    PerPage::Count(digits(value)?)
                });
            }
            "sessionScope" | "limit" | "orderBy" | "include" | "filter" | "page" | "perPage" => {
                return None;
            }
            _ => {}
        }
    }
    Some(Query {
        page: page.unwrap_or(0),
        per_page: per_page.unwrap_or(PerPage::Count(40)),
    })
}

fn digits(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|number| *number <= MAX_SAFE_INTEGER)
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

/// The message's wire timestamp: `createdAtZ`, else `createdAt` read in the server's local zone
/// as the original's `new Date` does. A local time that is ambiguous or absent is left to the
/// original.
fn effective_time(row: &MessageRow) -> Option<DateTime<Utc>> {
    match row.created_at_z {
        Some(at) => Some(at),
        None => Local
            .from_local_datetime(&row.created_at)
            .single()
            .map(|at| at.with_timezone(&Utc)),
    }
}

/// Symbols sort before digits, digits before letters, and letters case-insensitively, in the
/// ICU root order `localeCompare` uses for ASCII.
const SYMBOLS: &[u8] = b" _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn primary_weight(byte: u8) -> Option<u16> {
    match byte {
        b'0'..=b'9' => Some(100 + u16::from(byte - b'0')),
        b'a'..=b'z' => Some(200 + u16::from(byte - b'a')),
        b'A'..=b'Z' => Some(200 + u16::from(byte - b'A')),
        _ => SYMBOLS
            .iter()
            .position(|symbol| *symbol == byte)
            .map(|index| index as u16),
    }
}

/// Ids the collation below orders exactly: printable ASCII only.
fn collatable(id: &str) -> bool {
    id.bytes().all(|byte| primary_weight(byte).is_some())
}

/// Primary weights first (a shorter prefix sorts first), then lowercase before uppercase.
/// Callers check `collatable` first.
fn collate(left: &str, right: &str) -> Ordering {
    left.bytes()
        .map(primary_weight)
        .cmp(right.bytes().map(primary_weight))
        .then_with(|| {
            left.bytes()
                .map(|byte| byte.is_ascii_uppercase())
                .cmp(right.bytes().map(|byte| byte.is_ascii_uppercase()))
        })
}

/// The content shapes the original serves natively, with whether the message keeps its stored
/// type. `None` for shapes the original decodes differently.
pub(super) fn canonical_content(raw: &str) -> Option<(Value, bool)> {
    // Content that is not JSON is a plain string the original wraps as a text part.
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return Some((
            json!({"content": raw, "format": 2, "parts": [{"type": "text", "text": raw}]}),
            false,
        ));
    };
    let Value::Object(map) = parsed else {
        return None;
    };
    if map.get("format") == Some(&json!(2)) {
        v2_content(map).map(|content| (content, true))
    } else if map.get("format") == Some(&json!(1)) {
        v1_content(&map).map(|content| (content, false))
    } else {
        None
    }
}

/// The v2 shape, its key order retained: known keys only, and parts the original passes through.
fn v2_content(map: Map<String, Value>) -> Option<Value> {
    if !map
        .keys()
        .all(|key| matches!(key.as_str(), "format" | "parts" | "content"))
    {
        return None;
    }
    let Some(Value::Array(parts)) = map.get("parts") else {
        return None;
    };
    if !parts.iter().all(valid_part) {
        return None;
    }
    Some(Value::Object(map))
}

/// A text part with its string, or an image part with its payload.
fn valid_part(part: &Value) -> bool {
    let Value::Object(part) = part else {
        return false;
    };
    if part.len() != 2 {
        return false;
    }
    match part.get("type").and_then(Value::as_str) {
        Some("text") => part.get("text").is_some_and(Value::is_string),
        Some("image") => part.contains_key("image"),
        _ => false,
    }
}

/// The legacy `format: 1` shape with a string `content`; the original converts it to no parts.
fn v1_content(map: &Map<String, Value>) -> Option<Value> {
    if map.len() != 2 || !map.get("content").is_some_and(Value::is_string) {
        return None;
    }
    Some(json!({"format": 2, "parts": []}))
}

fn message_json(
    row: &MessageRow,
    created: DateTime<Utc>,
    content: Value,
    kind: Option<&str>,
) -> Value {
    let mut message = json!({
        "id": row.id,
        "role": row.role,
        "content": content,
        "createdAt": created.to_rfc3339_opts(SecondsFormat::Millis, true),
        "threadId": row.thread_id,
        "resourceId": row.resource_id,
    });
    // The row parser keeps a type only when it is set and is not the v2 marker.
    if let Some(kind) = kind.filter(|kind| !kind.is_empty() && *kind != "v2") {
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
