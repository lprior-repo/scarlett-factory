use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::{Head, denied, native_json, parsed_version, response, storage_failure};
use crate::units::{
    factory_scarlett_api_agents::agent_is_registered,
    parity::mastra::{
        stored_query::{Order, Page, QueryReader},
        stored_scope::{StoredAction, StoredScope},
    },
};

const COMPARED: [&str; 16] = [
    "name",
    "description",
    "instructions",
    "model",
    "modelList",
    "tools",
    "defaultOptions",
    "workflows",
    "agents",
    "integrationTools",
    "inputProcessors",
    "outputProcessors",
    "memory",
    "scorers",
    "requestContextSchema",
    "mcpClients",
];

async fn fetch_page(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    page: Page,
    Order { field, direction }: Order,
) -> Result<(Vec<Value>, i64), sqlx::Error> {
    let rows = sqlx::query(&format!(
        r#"WITH eligible AS (
               SELECT v.* FROM scarlett_agent_versions v
               WHERE v.org_id=$1 AND v.project_id=$2::uuid AND v."agentId"=$3
           ), page AS (
               SELECT * FROM eligible ORDER BY "{field}" {direction},"versionNumber" ASC,id ASC
               LIMIT $4 OFFSET $5
           )
           SELECT CASE WHEN page.id IS NOT NULL THEN to_jsonb(page) END AS version, total.total
           FROM (SELECT COUNT(*) AS total FROM eligible) total LEFT JOIN page ON TRUE
           ORDER BY page."{field}" {direction},page."versionNumber" ASC,page.id ASC"#
    ))
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(id)
    .bind(page.per_page)
    .bind(page.offset())
    .fetch_all(pool)
    .await?;
    let total = rows
        .first()
        .map(|row| row.try_get("total"))
        .transpose()?
        .unwrap_or_default();
    let mut versions = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(version) = row.try_get::<Option<Value>, _>("version")? {
            versions.push(parsed_version(version));
        }
    }
    Ok((versions, total))
}

pub(super) async fn list(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let mut reader = QueryReader::new(query);
    let page = reader.page(20);
    let order = reader.order(&["versionNumber", "createdAt"], "versionNumber", true);
    if let Err(refused) = reader.finish(headers) {
        return *refused;
    }
    match Head::load(pool, scope, id).await {
        Ok(Some(head)) if !head.allows(scope, StoredAction::Read, id, false) => {
            return denied(headers);
        }
        Ok(None) if !agent_is_registered(id) => return missing_agent(id, headers),
        Ok(_) => {}
        Err(error) => return storage_failure(&error, headers),
    }
    match fetch_page(pool, scope, id, page, order).await {
        Ok((versions, total)) => native_json(
            StatusCode::OK,
            json!({
                "versions":versions,
                "total":total,
                "page":page.page,
                "perPage":page.per_page,
                "hasMore":page.has_more(total)
            }),
            headers,
        ),
        Err(error) => storage_failure(&error, headers),
    }
}

fn missing_agent(id: &str, headers: &HeaderMap) -> Response {
    response(
        StatusCode::NOT_FOUND,
        format!("Agent with id {id} not found"),
        headers,
    )
}

async fn load(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    version_id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let missing = |suffix: &str| {
        response(
            StatusCode::NOT_FOUND,
            format!("Version with id {version_id} not found{suffix}"),
            headers,
        )
    };
    if version_id.contains('\0') {
        return Err(missing(""));
    }
    let version = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(v) FROM scarlett_agent_versions v WHERE v.org_id=$1 AND v.project_id=$2::uuid AND v.id=$3",
    )
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(version_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| storage_failure(&error, headers))?
    .ok_or_else(|| missing(""))?;
    if version["agentId"] != id {
        return Err(missing(&format!(" for agent {id}")));
    }
    Ok(parsed_version(version))
}

async fn readable(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Result<(), Response> {
    match Head::load(pool, scope, id).await {
        Ok(Some(head)) if !head.allows(scope, StoredAction::Read, id, false) => {
            Err(denied(headers))
        }
        Ok(_) => Ok(()),
        Err(error) => Err(storage_failure(&error, headers)),
    }
}

pub(super) async fn get(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    version_id: &str,
    headers: &HeaderMap,
) -> Response {
    let found = match readable(pool, scope, id, headers).await {
        Ok(()) => load(pool, scope, id, version_id, headers).await,
        Err(refused) => Err(refused),
    };
    match found {
        Ok(version) => native_json(StatusCode::OK, version, headers),
        Err(refused) => refused,
    }
}

pub(super) async fn compare(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let mut reader = QueryReader::new(query);
    let from = reader.required_text("from");
    let to = reader.required_text("to");
    if let Err(refused) = reader.finish(headers) {
        return *refused;
    }
    if let Err(refused) = readable(pool, scope, id, headers).await {
        return refused;
    }
    let from = match load(pool, scope, id, &from, headers).await {
        Ok(version) => version,
        Err(refused) => return refused,
    };
    let to = match load(pool, scope, id, &to, headers).await {
        Ok(version) => version,
        Err(refused) => return refused,
    };
    let diffs: Vec<_> = COMPARED
        .iter()
        .filter(|field| from.get(**field) != to.get(**field))
        .map(|field| {
            let mut diff = Map::from_iter([("field".to_owned(), json!(field))]);
            for (key, version) in [("previousValue", &from), ("currentValue", &to)] {
                if let Some(value) = version.get(*field) {
                    diff.insert(key.to_owned(), value.clone());
                }
            }
            Value::Object(diff)
        })
        .collect();
    native_json(
        StatusCode::OK,
        json!({"diffs":diffs,"fromVersion":from,"toVersion":to}),
        headers,
    )
}
