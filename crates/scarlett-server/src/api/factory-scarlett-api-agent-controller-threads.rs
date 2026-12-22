use std::borrow::Cow;

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::TryStreamExt;
use scarlett_core::contracts::js_json::array_index;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, types::Json};

use super::{controller_not_found, json_kind, native_json, plain_loopback_request};
use crate::units::{
    ProjectReads, QueryPairs, factory_js_text::js_number,
    factory_session_reads::guarded_session_resource_with_live_strict, hono_decode_component,
    hono_query_pairs,
};

const THREAD_PAGE_FLOOR: usize = 50;
const THREADS_SQL: &str = r#"
    SELECT id, title, metadata,
           date_trunc('milliseconds', COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC')) AS updated_at
    FROM scarlett_threads
    WHERE "resourceId" = $1 AND ($2::jsonb IS NULL OR metadata @> $2)
    ORDER BY date_trunc('milliseconds', COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC')) DESC, id DESC
"#;

#[derive(sqlx::FromRow)]
struct Thread {
    id: String,
    title: String,
    metadata: Option<Value>,
    updated_at: DateTime<Utc>,
}

struct ThreadQuery {
    tags: Map<String, Value>,
    limit: Option<usize>,
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Metadata(#[from] serde_json::Error),
}

pub(super) async fn handle(
    storage: ProjectReads,
    registry: &super::Registry,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    let integrations = storage.integrations;
    let live_resource = if controller_id == "code" {
        registry.resource_for(&session_id).await
    } else {
        None
    };
    let resource = match guarded_session_resource_with_live_strict(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => return session_not_found(headers),
        Err(error) => return thread_error(error.into(), headers),
    };
    let pairs = hono_query_pairs(&request);
    let query = match parse_query(&pairs) {
        Ok(query) => query,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":issues}),
                headers,
            );
        }
    };
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    match list(&storage.pool, &resource, query).await {
        Ok(threads) => native_json(StatusCode::OK, json!({"threads":threads}), headers),
        Err(error) => thread_error(error, headers),
    }
}


pub(super) fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn thread_error(error: ReadError, headers: &HeaderMap) -> Response {
    eprintln!("Native controller thread list failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error listing controller threads"}),
        headers,
    )
}

#[derive(Default)]
pub(super) enum Parameter<'a> {
    #[default]
    Missing,
    Single(Cow<'a, str>),
    Repeated,
}

pub(super) fn safe_key(key: &str) -> bool {
    !matches!(key, "__proto__" | "prototype" | "constructor")
}

pub(super) fn parameter<'q>(pairs: &'q QueryPairs<'_>, name: &str) -> Parameter<'q> {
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

fn parse_query(pairs: &QueryPairs<'_>) -> Result<ThreadQuery, Vec<Value>> {
    let mut issues = Vec::new();
    if !matches!(parameter(pairs, "sessionScope"), Parameter::Missing) {
        issues.push(json!({"field":"sessionScope", "message":"sessionScope was removed; address the session by sessionId"}));
    }
    let limit = match parameter(pairs, "limit") {
        Parameter::Missing => None,
        Parameter::Single(text) => Some(js_number(Some(&text))),
        Parameter::Repeated => Some(f64::NAN),
    };
    let limit = limit.and_then(|number| {
        if !number.is_finite() {
            let received = if number.is_nan() {
                "NaN"
            } else if number.is_sign_negative() {
                "-Infinity"
            } else {
                "Infinity"
            };
            issues.push(invalid_type("limit", "number", received));
        }
        (number.is_finite() && number > 0.0).then(|| number.floor() as usize)
    });
    let mut tags = Map::new();
    if let Parameter::Single(text) = parameter(pairs, "tags") {
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(entries)) => {
                let mut invalid_tags = Vec::new();
                for (key, value) in entries {
                    if key == "__proto__" {
                        continue;
                    }
                    if !value.is_string() {
                        invalid_tags.push((key, json_kind(&value)));
                    } else if !reserved(&key) {
                        tags.insert(key, value);
                    }
                }
                invalid_tags.sort_by_key(|(key, _)| array_index(key).unwrap_or(u32::MAX));
                for (key, kind) in invalid_tags {
                    issues.push(invalid_type(&format!("tags.{key}"), "string", kind));
                }
            }
            Ok(value) => issues.push(invalid_type("tags", "record", json_kind(&value))),
            Err(_) => {}
        }
    }
    if issues.is_empty() {
        Ok(ThreadQuery { tags, limit })
    } else {
        Err(issues)
    }
}

pub(super) fn invalid_type(field: &str, expected: &str, received: &str) -> Value {
    json!({"field":field,"message":format!("Invalid input: expected {expected}, received {received}")})
}

pub(super) fn reserved(key: &str) -> bool {
    key.starts_with("modeModelId_")
        || matches!(
            key,
            "currentModelId"
                | "modelPersistenceVersion"
                | "currentModeId"
                | "observerModelId"
                | "reflectorModelId"
                | "observerModelSelection"
                | "reflectorModelSelection"
                | "observationThreshold"
                | "reflectionThreshold"
                | "tokenUsage"
                | "ownerId"
                | "createdBy"
                | "factorySessionId"
                | "factoryWorkItemId"
                | "thinkingLevel"
                | "notifications"
                | "permissionRules"
        )
}

pub(super) fn valid_metadata_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    key.len() <= 128
        && safe_key(key)
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn metadata(raw: Option<Value>) -> Result<Map<String, Value>, serde_json::Error> {
    let value = match raw {
        Some(Value::String(text)) => serde_json::from_str(&text)?,
        Some(value) => value,
        None => return Ok(Map::new()),
    };
    Ok(match value {
        Value::Object(object) => object,
        Value::Array(values) => values
            .into_iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => Map::new(),
    })
}

async fn list(pool: &PgPool, resource: &str, query: ThreadQuery) -> Result<Vec<Value>, ReadError> {
    let can_push_tags = query.tags.keys().all(|key| valid_metadata_key(key));
    let storage_tags = (can_push_tags && !query.tags.is_empty()).then_some(Json(&query.tags));
    let storage_limit = query.limit.filter(|_| can_push_tags);
    if storage_limit == Some(0) {
        return Ok(Vec::new());
    }
    let mut page_end = storage_limit.map(|limit| limit.max(THREAD_PAGE_FLOOR));
    let mut read_count = 0_usize;
    let mut stream = sqlx::query_as::<_, Thread>(THREADS_SQL)
        .bind(resource)
        .bind(storage_tags)
        .fetch(pool);
    let mut candidates = Vec::new();
    while let Some(row) = stream.try_next().await? {
        let tags = metadata(row.metadata)?;
        if tags.get("forkedSubagent") != Some(&Value::Bool(true))
            && query
                .tags
                .iter()
                .all(|(key, value)| tags.get(key) == Some(value))
            && storage_limit.is_none_or(|limit| candidates.len() < limit)
        {
            candidates.push((row.id, row.title, row.updated_at, tags));
        }
        if let Some(end) = page_end {
            read_count += 1;
            if read_count == end {
                if storage_limit.is_some_and(|limit| candidates.len() >= limit) {
                    break;
                }
                page_end = Some(end.saturating_mul(2));
            }
        }
    }
    let count = query.limit.unwrap_or(candidates.len());
    Ok(candidates
        .into_iter()
        .take(count)
        .map(|(id, title, updated_at, mut tags)| {
            tags.retain(|key, value| key != "__proto__" && !reserved(key) && value.is_string());
            let mut body = json!({"id":id,"title":title});
            if !tags.is_empty() {
                body["tags"] = Value::Object(tags);
            }
            body["updatedAt"] =
                Value::String(updated_at.to_rfc3339_opts(SecondsFormat::Millis, true));
            body["state"] = Value::String("idle".to_owned());
            body
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unknown_session_is_not_found_but_known_empty_session_lists_no_threads() {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path().unwrap())
            .await
            .unwrap();
        let mut storage = super::super::test_support::storage_at(&db.url());
        storage.integrations = &["github"];
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await.unwrap())
            .await
            .unwrap();
        db.apply(include_str!("../../../../rust/parity/sql/web-project-source-control-fixtures.sql"))
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO source_control_sessions \
             (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, visibility, created_at, updated_at) \
             VALUES ('5c000000-0000-4000-8000-0000000000fb', 'thread-list-private-session', \
             '5c000000-0000-4000-8000-0000000000e1', '5c000000-0000-4000-8000-0000000000c1', \
             'local', 'other-user', 'feature/private', 'main', 'private', now(), now())",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        drop(storage);

        let request = || {
            axum::http::Request::builder()
                .uri("/api/agent-controller/code/sessions/session/threads")
                .header(axum::http::header::HOST, "localhost")
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let mut storage = super::super::test_support::storage_at(&db.url());
        storage.integrations = &["github"];
        let response = handle(
            storage,
            &super::super::test_support::registry(),
            "code",
            "sc-fixture-session-local",
            request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"threads":[]}));

        for session_id in ["thread-list-missing-session", "thread-list-private-session"] {
            let mut storage = super::super::test_support::storage_at(&db.url());
            storage.integrations = &["github"];
            let response = handle(
                storage,
                &super::super::test_support::registry(),
                "code",
                session_id,
                request(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"error":"Session not found"})
            );
        }
    }

    #[tokio::test]
    async fn live_registered_draft_session_lists_empty_before_thread_persistence() {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path().unwrap())
            .await
            .unwrap();
        let storage = super::super::test_support::storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await.unwrap())
            .await
            .unwrap();
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        let registry = super::super::Registry::new(receiver);
        registry.shard("live-draft").lock().await.insert(
            "live-draft".to_owned(),
            super::super::lifecycle::Session {
                resource: "local".to_owned(),
                thread: "live-draft".to_owned(),
                tags: Map::new(),
                stream: None,
                hub: std::sync::Arc::new(scarlett_runtime::turn::approval_park::ApprovalHub::default()),
            },
        );
        let request = axum::http::Request::builder()
            .uri("/api/agent-controller/code/sessions/live-draft/threads")
            .header(axum::http::header::HOST, "localhost")
            .body(axum::body::Body::empty())
            .unwrap();

        let response = handle(storage, &registry, "code", "live-draft", request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"threads":[]}));
    }

    #[tokio::test]
    async fn list_order_matches_millisecond_timestamp_projection_and_id_tie_break() {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path().unwrap())
            .await
            .unwrap();
        let storage = super::super::test_support::storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await.unwrap())
            .await
            .unwrap();
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
               VALUES
               ('z-same-ms', 'local', 'z', '{}', '2026-01-01', '2026-01-01', '2026-01-01 00:00:00.000100+00', '2026-01-01 00:00:00.000100+00'),
               ('a-same-ms', 'local', 'a', '{}', '2026-01-01', '2026-01-01', '2026-01-01 00:00:00.000900+00', '2026-01-01 00:00:00.000900+00'),
               ('later-ms', 'local', 'later', '{}', '2026-01-01', '2026-01-01', '2026-01-01 00:00:00.001000+00', '2026-01-01 00:00:00.001000+00')"#,
        )
        .execute(&storage.pool)
        .await
        .unwrap();

        let threads = list(
            &storage.pool,
            "local",
            ThreadQuery {
                tags: Map::new(),
                limit: None,
            },
        )
        .await
        .unwrap();
        let ids: Vec<_> = threads
            .iter()
            .map(|thread| thread["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["later-ms", "z-same-ms", "a-same-ms"]);
        assert_eq!(threads[1]["updatedAt"], "2026-01-01T00:00:00.000Z");
        assert_eq!(threads[2]["updatedAt"], threads[1]["updatedAt"]);

        let first_page = list(
            &storage.pool,
            "local",
            ThreadQuery {
                tags: Map::new(),
                limit: Some(1),
            },
        )
        .await
        .unwrap();
        assert_eq!(first_page[0]["id"], "later-ms");
    }
}
