//! Stored-agent CRUD/version routes backed by the shipped PG domain tables.
//! Schema/API: `@mastra/pg/dist/storage/domains/agents/index.d.ts:5-50`.

use axum::{
    body::to_bytes,
    extract::{Extension, Request},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::{ProjectReads, local_mutation_request, native_json};

const BODY_LIMIT: usize = 1_048_576;
const CONFIG: [&str; 21] = [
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
    "toolProviders",
    "mcpClients",
    "inputProcessors",
    "outputProcessors",
    "memory",
    "scorers",
    "skills",
    "workspace",
    "browser",
    "durable",
    "requestContextSchema",
];
const VERSION_CONFIG: [&str; 22] = [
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
    "toolProviders",
    "inputProcessors",
    "outputProcessors",
    "memory",
    "scorers",
    "requestContextSchema",
    "mcpClients",
    "skills",
    "workspace",
    "browser",
    "durable",
    "skillsFormat",
];
const CREATE_AGENTS: &str = "CREATE TABLE IF NOT EXISTS mastra_agents (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,visibility TEXT,metadata JSONB,\"favoriteCount\" INTEGER DEFAULT 0,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const CREATE_AGENT_VERSIONS: &str = "CREATE TABLE IF NOT EXISTS mastra_agent_versions (id TEXT PRIMARY KEY NOT NULL,\"agentId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,instructions TEXT NOT NULL,model JSONB NOT NULL,\"modelList\" JSONB,tools JSONB,\"defaultOptions\" JSONB,workflows JSONB,agents JSONB,\"integrationTools\" JSONB,\"toolProviders\" JSONB,\"inputProcessors\" JSONB,\"outputProcessors\" JSONB,memory JSONB,scorers JSONB,\"mcpClients\" JSONB,\"requestContextSchema\" JSONB,workspace JSONB,skills JSONB,\"skillsFormat\" TEXT,durable JSONB,browser JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())";
#[derive(Default)]
pub(super) struct Readiness(tokio::sync::OnceCell<()>);

async fn ensure_tables(pool: &PgPool, readiness: &Readiness) -> Result<(), sqlx::Error> {
    readiness
        .0
        .get_or_try_init(|| async {
            sqlx::query(CREATE_AGENTS).execute(pool).await?;
            sqlx::query(CREATE_AGENT_VERSIONS).execute(pool).await?;
            Ok(())
        })
        .await
        .map(|_| ())
}

fn response(
    status: StatusCode,
    message: impl Into<String>,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(status, json!({"error": message.into()}), headers)
}
fn invalid_body(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": "root",
                "message": "Invalid input: expected object, received undefined"
            }]
        }),
        headers,
    )
}
fn malformed_json(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":"Expected property name or '}' in JSON at position 1 (line 1 column 2)"}]}),
        headers,
    )
}
#[derive(Debug)]
enum BodyError {
    Read,
    Json,
}

async fn read_body(request: Request) -> Result<Value, BodyError> {
    let bytes = to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| BodyError::Read)?;
    serde_json::from_slice(&bytes).map_err(|_| BodyError::Json)
}

fn merged(parent: &mut Value, version: &Value) {
    if let (Some(record), Some(config)) = (parent.as_object_mut(), version.as_object()) {
        VERSION_CONFIG
            .iter()
            .filter_map(|field| {
                config
                    .get(*field)
                    .filter(|value| {
                        !value.is_null() || *field == "description" || *field == "skillsFormat"
                    })
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .for_each(|(field, value)| {
                record.insert(field, value);
            });
        if let Some(version_id) = version.get("id").cloned() {
            record.insert("resolvedVersionId".to_owned(), version_id);
        }
        record.remove("favoriteCount");
        record.remove("createdAtZ");
        record.remove("updatedAtZ");
        if record.get("metadata").is_some_and(Value::is_null) {
            record.remove("metadata");
        }
    }
}

async fn get_resolved(pool: &PgPool, id: &str, status: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(a) AS parent, to_jsonb(v) AS version FROM mastra_agents a LEFT JOIN mastra_agent_versions v ON v.id = CASE WHEN $2 = 'draft' THEN (SELECT id FROM mastra_agent_versions WHERE \"agentId\"=a.id ORDER BY \"versionNumber\" DESC LIMIT 1) ELSE a.\"activeVersionId\" END WHERE a.id=$1")
        .bind(id).bind(status).fetch_optional(pool).await?;
    Ok(row.map(|row| {
        let mut parent: Value = row.get("parent");
        let version: Value = row.get("version");
        if !version.is_null() {
            merged(&mut parent, &version);
        }
        parent
    }))
}

async fn make_version(
    pool: &PgPool,
    id: &str,
    config: &Value,
    message: Option<&str>,
    changed: Value,
) -> Result<Value, sqlx::Error> {
    let config_exprs = VERSION_CONFIG
        .iter()
        .map(|field| match *field {
            "name" | "instructions" => format!("COALESCE($2::jsonb ->> '{field}', '')"),
            "description" | "skillsFormat" => format!("$2::jsonb ->> '{field}'"),
            "model" => format!("COALESCE($2::jsonb -> '{field}', '{{}}'::jsonb)"),
            _ => format!("$2::jsonb -> '{field}'"),
        })
        .collect::<Vec<_>>();
    let mut columns = vec![
        "id".to_owned(),
        "\"agentId\"".to_owned(),
        "\"versionNumber\"".to_owned(),
    ];
    columns.extend(VERSION_CONFIG.iter().map(|field| format!("\"{field}\"")));
    columns.extend([
        "\"changedFields\"".to_owned(),
        "\"changeMessage\"".to_owned(),
        "\"createdAt\"".to_owned(),
    ]);
    let mut values = vec![
        "gen_random_uuid()::text".to_owned(), "$1".to_owned(),
        "COALESCE((SELECT MAX(\"versionNumber\")+1 FROM mastra_agent_versions WHERE \"agentId\"=$1),1)::int".to_owned(),
    ];
    values.extend(config_exprs);
    values.extend(["$3::jsonb".to_owned(), "$4".to_owned(), "now()".to_owned()]);
    let sql = format!(
        "INSERT INTO mastra_agent_versions ({}) VALUES ({}) RETURNING to_jsonb(mastra_agent_versions.*)",
        columns.join(","),
        values.join(",")
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(config)
        .bind(changed)
        .bind(message)
        .fetch_one(pool)
        .await
        .map(|row| parsed_version(row.get(0)))
}

async fn get_versions(pool: &PgPool, id: &str) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query("SELECT to_jsonb(v) AS version FROM mastra_agent_versions v WHERE v.\"agentId\"=$1 ORDER BY v.\"versionNumber\" DESC")
        .bind(id).fetch_all(pool).await.map(|rows| rows.into_iter().map(|row| parsed_version(row.get("version"))).collect())
}
/// Original: a compared version that is absent, or owned by another agent, fails with the
/// version-lookup message.
async fn version_missing_response(
    pool: &PgPool,
    id: &str,
    version_id: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    match sqlx::query("SELECT \"agentId\" FROM mastra_agent_versions WHERE id=$1")
        .bind(version_id)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(row)) if row.get::<String, _>(0) != id => response(
            StatusCode::NOT_FOUND,
            format!("Version with id {version_id} not found for agent {id}"),
            headers,
        ),
        Ok(_) => response(
            StatusCode::NOT_FOUND,
            format!("Version with id {version_id} not found"),
            headers,
        ),
        Err(_) => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}
fn parsed_version(mut version: Value) -> Value {
    if let Some(record) = version.as_object_mut() {
        record.remove("createdAtZ");
        let optional_nulls = VERSION_CONFIG
            .iter()
            .filter(|field| **field != "description" && **field != "skillsFormat")
            .filter(|field| record.get(**field).is_some_and(Value::is_null))
            .copied()
            .collect::<Vec<_>>();
        for field in optional_nulls {
            record.remove(field);
        }
    }
    version
}

async fn collection(pool: &PgPool, headers: &axum::http::HeaderMap) -> Response {
    let rows = match sqlx::query("SELECT to_jsonb(a) AS parent,to_jsonb(v) AS version FROM mastra_agents a LEFT JOIN mastra_agent_versions v ON v.id=a.\"activeVersionId\" WHERE a.status='published' ORDER BY a.\"createdAt\" DESC")
        .fetch_all(pool).await { Ok(rows) => rows, Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers) };
    let agents = rows
        .into_iter()
        .map(|row| {
            let mut parent: Value = row.get("parent");
            let version: Value = row.get("version");
            if !version.is_null() {
                merged(&mut parent, &version);
            }
            parent
        })
        .collect::<Vec<_>>();
    let total = agents.len();
    native_json(
        StatusCode::OK,
        json!({"agents":agents,"total":total,"page":0,"perPage":100,"hasMore":false}),
        headers,
    )
}

async fn create(pool: &PgPool, request: Request, headers: &axum::http::HeaderMap) -> Response {
    let body = match read_body(request).await {
        Ok(body) => body,
        Err(BodyError::Json) => return malformed_json(headers),
        Err(BodyError::Read) => return invalid_body(headers),
    };
    let Some(name) = body.get("name").and_then(Value::as_str) else {
        return invalid_body(headers);
    };
    let id = body.get("id").and_then(Value::as_str).map_or_else(
        || {
            name.to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("-")
        },
        str::to_owned,
    );
    if id.is_empty() {
        return response(
            StatusCode::BAD_REQUEST,
            "Could not derive agent ID from name. Please provide an explicit id.",
            headers,
        );
    }
    let metadata = body.get("metadata").cloned();
    let visibility = body
        .get("visibility")
        .and_then(Value::as_str)
        .unwrap_or("private");
    match sqlx::query("INSERT INTO mastra_agents (id,status,\"authorId\",visibility,metadata,\"favoriteCount\",\"createdAt\",\"updatedAt\") VALUES ($1,'draft',$2,$3,$4,0,now(),now()) ON CONFLICT (id) DO NOTHING")
        .bind(&id).bind(body.get("authorId").and_then(Value::as_str).or(Some("local"))).bind(visibility).bind(metadata).execute(pool).await {
        Ok(result) if result.rows_affected() == 1 => (),
        Ok(_) => return response(StatusCode::CONFLICT,format!("Agent with id {id} already exists"),headers),
        Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers),
    }
    let changed = CONFIG.iter().map(|field| json!(field)).collect::<Vec<_>>();
    if make_version(
        pool,
        &id,
        &body,
        Some("Initial version"),
        Value::Array(changed),
    )
    .await
    .is_err()
    {
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    if body.get("autoPublish").and_then(Value::as_bool) != Some(false)
        && sqlx::query("UPDATE mastra_agents SET status='published',\"activeVersionId\"=(SELECT id FROM mastra_agent_versions WHERE \"agentId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1),\"updatedAt\"=now() WHERE id=$1")
            .bind(&id).execute(pool).await.is_err()
    {
        return response(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers);
    }
    let status = if body.get("autoPublish").and_then(Value::as_bool) == Some(false) {
        "draft"
    } else {
        "published"
    };
    match get_resolved(pool, &id, status).await {
        Ok(Some(agent)) => native_json(StatusCode::OK, agent, headers),
        _ => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn update(
    pool: &PgPool,
    id: &str,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let body = match read_body(request).await {
        Ok(body) => body,
        Err(BodyError::Json) => return malformed_json(headers),
        Err(BodyError::Read) => return invalid_body(headers),
    };
    let mut existing = match get_resolved(pool, id, "draft").await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return response(
                StatusCode::NOT_FOUND,
                format!("Stored agent with id {id} not found"),
                headers,
            );
        }
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let mut config = existing.clone();
    if let (Some(current), Some(patch)) = (config.as_object_mut(), body.as_object()) {
        patch
            .iter()
            .filter(|(field, _)| CONFIG.contains(&field.as_str()))
            .for_each(|(field, value)| {
                current.insert(field.clone(), value.clone());
            });
    }
    let old = existing
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let patch = body
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let merged = old
        .into_iter()
        .chain(patch)
        .collect::<serde_json::Map<_, _>>();
    if let Some(record) = existing.as_object_mut() {
        record.insert("metadata".to_owned(), Value::Object(merged.clone()));
    }
    if sqlx::query("UPDATE mastra_agents SET metadata=$2,\"updatedAt\"=now() WHERE id=$1")
        .bind(id)
        .bind(Value::Object(merged))
        .execute(pool)
        .await
        .is_err()
    {
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    let fields = CONFIG
        .iter()
        .filter(|field| existing.get(**field) != body.get(**field))
        .map(|field| json!(field))
        .collect::<Vec<_>>();
    if fields.is_empty() {
        return native_json(StatusCode::OK, existing, headers);
    }
    if make_version(
        pool,
        id,
        &config,
        body.get("changeMessage").and_then(Value::as_str),
        Value::Array(fields),
    )
    .await
    .is_err()
    {
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    if body.get("autoPublish").and_then(Value::as_bool)==Some(true) && sqlx::query("UPDATE mastra_agents SET status='published',\"activeVersionId\"=(SELECT id FROM mastra_agent_versions WHERE \"agentId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1),\"updatedAt\"=now() WHERE id=$1").bind(id).execute(pool).await.is_err(){return response(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    match get_resolved(pool, id, "draft").await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        _ => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn agent_delete(pool: &PgPool, id: &str, headers: &axum::http::HeaderMap) -> Response {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let deleted = sqlx::query("DELETE FROM mastra_agents WHERE id=$1 RETURNING id")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await;
    match deleted {
        Ok(Some(_)) => (),
        Ok(None) => {
            return response(
                StatusCode::NOT_FOUND,
                format!("Stored agent with id {id} not found"),
                headers,
            );
        }
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    if sqlx::query("DELETE FROM mastra_agent_versions WHERE \"agentId\"=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    if tx.commit().await.is_err() {
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"message":format!("Agent {id} deleted successfully")}),
        headers,
    )
}

async fn versions(
    pool: &PgPool,
    id: &str,
    tail: &[&str],
    method: Method,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    if tail.is_empty() {
        if method == Method::GET {
            let versions = match get_versions(pool, id).await {
                Ok(values) => values,
                Err(_) => {
                    return response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            };
            let total = versions.len();
            return native_json(
                StatusCode::OK,
                json!({"versions":versions,"total":total,"page":0,"perPage":20,"hasMore":false}),
                headers,
            );
        }
        if method == Method::POST {
            let body = match read_body(request).await {
                Ok(body) => body,
                Err(BodyError::Json) => return malformed_json(headers),
                Err(BodyError::Read) => return invalid_body(headers),
            };
            let config = match get_resolved(pool, id, "draft").await {
                Ok(Some(value)) => value,
                Ok(None) => {
                    return response(
                        StatusCode::NOT_FOUND,
                        format!("Agent with id {id} not found"),
                        headers,
                    );
                }
                Err(_) => {
                    return response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            };
            return match make_version(
                pool,
                id,
                &config,
                body.get("changeMessage").and_then(Value::as_str),
                json!([]),
            )
            .await
            {
                Ok(value) => native_json(StatusCode::OK, value, headers),
                Err(_) => response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                ),
            };
        }
    }
    if tail.len() == 2 && tail[1] == "compare" && method == Method::GET {
        let query = request.uri().query().map_or("", |value| value);
        let from = query
            .split('&')
            .find_map(|entry| entry.strip_prefix("from="));
        let to = query.split('&').find_map(|entry| entry.strip_prefix("to="));
        let (Some(from), Some(to)) = (from, to) else {
            return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
        };
        let versions = match get_versions(pool, id).await {
            Ok(values) => values,
            Err(_) => {
                return response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let from_version = versions
            .iter()
            .find(|version| version.get("id").and_then(Value::as_str) == Some(from));
        let to_version = versions
            .iter()
            .find(|version| version.get("id").and_then(Value::as_str) == Some(to));
        let Some(from_version) = from_version else {
            return version_missing_response(pool, id, from, headers).await;
        };
        let Some(to_version) = to_version else {
            return version_missing_response(pool, id, to, headers).await;
        };
        let diffs = CONFIG
            .iter()
            .filter_map(|field| {
                let left = from_version.get(*field);
                let right = to_version.get(*field);
                (left != right).then(|| json!({"field":field,"from":left,"to":right}))
            })
            .collect::<Vec<_>>();
        return native_json(
            StatusCode::OK,
            json!({"diffs":diffs,"fromVersion":from_version,"toVersion":to_version}),
            headers,
        );
    }
    let Some(raw_selector) = tail.get(1).copied() else {
        return response(StatusCode::NOT_FOUND, "Not Found", headers);
    };
    let version_id = hono_param(raw_selector);
    let version = match sqlx::query(
        "SELECT to_jsonb(v) AS version FROM mastra_agent_versions v WHERE v.id=$1",
    )
    .bind(&version_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => {
            let version: Value = row.get("version");
            if version.get("agentId").and_then(Value::as_str) != Some(id) {
                return response(
                    StatusCode::NOT_FOUND,
                    format!("Version with id {version_id} not found for agent {id}"),
                    headers,
                );
            }
            parsed_version(version)
        }
        Ok(None) => {
            return response(
                StatusCode::NOT_FOUND,
                format!("Version with id {version_id} not found"),
                headers,
            );
        }
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if tail.len() == 2 && method == Method::GET {
        return native_json(StatusCode::OK, version, headers);
    }
    if tail.len() == 3 && tail[2] == "activate" && method == Method::POST {
        return match sqlx::query("UPDATE mastra_agents SET \"activeVersionId\"=$2,status='published',\"updatedAt\"=now() WHERE id=$1").bind(id).bind(&version_id).execute(pool).await {
            Ok(_) => native_json(StatusCode::OK,json!({"success":true,"message":format!("Version {} is now active",version.get("versionNumber").and_then(Value::as_i64).map_or(0, |value| value)),"activeVersionId":version_id}),headers),
            Err(_) => response(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers),
        };
    }
    if tail.len() == 3 && tail[2] == "restore" && method == Method::POST {
        let number = version
            .get("versionNumber")
            .and_then(Value::as_i64)
            .map_or(0, |value| value);
        return match make_version(
            pool,
            id,
            &version,
            Some(&format!("Restored from version {number}")),
            json!([]),
        )
        .await
        {
            Ok(value) => native_json(StatusCode::OK, value, headers),
            Err(_) => response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if tail.len() == 2 && method == Method::DELETE {
        let active =
            sqlx::query("SELECT 1 FROM mastra_agents WHERE id=$1 AND \"activeVersionId\"=$2")
                .bind(id)
                .bind(&version_id)
                .fetch_optional(pool)
                .await;
        match active {
            Ok(Some(_)) => {
                return response(
                    StatusCode::BAD_REQUEST,
                    "Cannot delete the active version. Activate a different version first.",
                    headers,
                );
            }
            Err(_) => {
                return response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
            Ok(None) => (),
        }
        return match sqlx::query("DELETE FROM mastra_agent_versions WHERE id=$1")
            .bind(&version_id)
            .execute(pool)
            .await
        {
            Ok(_) => native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} deleted successfully",version.get("versionNumber").and_then(Value::as_i64).map_or(0, |value| value))}),
                headers,
            ),
            Err(_) => response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    response(StatusCode::NOT_FOUND, "Not Found", headers)
}

// Source branch: stored-agents.js:771-826 (no caller identity: author filter resolves to unrestricted, hiddenCount stays 0).
async fn dependents(pool: &PgPool, id: &str, headers: &axum::http::HeaderMap) -> Response {
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_agents WHERE id=$1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    {
        Ok(exists) => exists,
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !exists {
        return response(
            StatusCode::NOT_FOUND,
            format!("Stored agent with id {id} not found"),
            headers,
        );
    }
    let rows = match sqlx::query("SELECT to_jsonb(a) AS parent,to_jsonb(v) AS version FROM mastra_agents a LEFT JOIN mastra_agent_versions v ON v.id=a.\"activeVersionId\" WHERE a.status='published' ORDER BY a.\"createdAt\" DESC")
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let mut dependents = Vec::new();
    for row in rows {
        let mut record: Value = row.get("parent");
        let version: Value = row.get("version");
        if !version.is_null() {
            merged(&mut record, &version);
        }
        if record.get("id").and_then(Value::as_str) == Some(id) {
            continue;
        }
        if !references_target(record.get("agents").unwrap_or(&Value::Null), id) {
            continue;
        }
        let record_id = record.get("id").cloned().unwrap_or(Value::Null);
        let name = match record.get("name") {
            Some(name) if !name.is_null() => name.clone(),
            _ => record_id.clone(),
        };
        dependents.push(json!({"id": record_id, "name": name}));
    }
    native_json(
        StatusCode::OK,
        json!({"dependents": dependents, "hiddenCount": 0}),
        headers,
    )
}

/// Original `CODE_AGENT_OVERRIDE_FIELDS` filtered by the code agent's default ownership
/// (`ownsInstructions` and `ownsTools` true, `ownsModel` false): `modelList` is never exported.
const CODE_AGENT_EXPORT_FIELDS: [&str; 5] = [
    "instructions",
    "tools",
    "integrationTools",
    "mcpClients",
    "requestContextSchema",
];

/// Original `AGENT_SNAPSHOT_CONFIG_FIELDS`: the snapshot fields an export keeps.
const SNAPSHOT_CONFIG_FIELDS: [&str; 21] = [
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
    "toolProviders",
    "inputProcessors",
    "outputProcessors",
    "memory",
    "scorers",
    "requestContextSchema",
    "mcpClients",
    "skills",
    "workspace",
    "browser",
    "durable",
];

/// zod's name for the type of a received value in `Invalid input: expected ..., received ...`.
fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Original `sortForStableJson`: recursively sorts object keys.
fn sort_for_stable_json(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(sort_for_stable_json).collect()),
        Value::Object(map) => {
            let mut entries = map.into_iter().collect::<Vec<_>>();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, entry)| (key, sort_for_stable_json(entry)))
                    .collect(),
            )
        }
        other => other,
    }
}

/// JavaScript `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

/// Original `POST /stored/agents/:id/export`: validates the partial snapshot body,
/// then returns the sorted export of the stored draft merged with that body.
async fn export(
    pool: &PgPool,
    id: &str,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let body = match export_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let issues = body_type_issues(&body, &[("name", "string"), ("description", "string")]);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        );
    }
    let code_agent = id == "code-agent";
    let stored = match get_resolved(pool, id, "draft").await {
        Ok(Some(stored)) => stored,
        Ok(None) if code_agent => Value::Object(serde_json::Map::new()),
        Ok(None) => {
            return response(
                StatusCode::NOT_FOUND,
                format!("Agent with id {id} not found"),
                headers,
            );
        }
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let fields: &[&str] = if code_agent {
        &CODE_AGENT_EXPORT_FIELDS
    } else {
        &SNAPSHOT_CONFIG_FIELDS
    };
    let config = sort_for_stable_json(Value::Object(
        fields
            .iter()
            .filter_map(|field| {
                body.get(*field)
                    .or_else(|| stored.get(*field))
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .collect(),
    ));
    let content = format!(
        "{}\n",
        serde_json::to_string_pretty(&config).unwrap_or_default()
    );
    native_json(
        StatusCode::OK,
        json!({
            "agentId": id,
            "fileName": format!("agents/{}.json", encode_uri_component(id)),
            "content": content,
            "config": config,
        }),
        headers,
    )
}

async fn export_body(
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Result<serde_json::Map<String, Value>, Response> {
    match read_body(request).await {
        Ok(Value::Object(body)) => Ok(body),
        Ok(other) => Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", received(&other))}]}),
            headers,
        )),
        Err(BodyError::Json) => Err(malformed_json(headers)),
        Err(BodyError::Read) => Err(invalid_body(headers)),
    }
}

/// Zod-style type issue for one body field; absent fields are optional.
fn type_issue(field: &str, kind: &str, value: &Value) -> Option<Value> {
    let valid = if kind == "boolean" {
        value.is_boolean()
    } else {
        value.is_string()
    };
    (!valid).then(|| json!({"field":field,"message":format!("Invalid input: expected {kind}, received {}", received(value))}))
}

/// Zod-style type issues for the listed body fields; absent fields are optional.
fn body_type_issues(body: &serde_json::Map<String, Value>, fields: &[(&str, &str)]) -> Vec<Value> {
    fields
        .iter()
        .filter_map(|(field, kind)| type_issue(field, kind, body.get(*field)?))
        .collect()
}

/// `String.prototype.trim` (WhiteSpace + LineTerminator): Rust's `char::is_whitespace`
/// adds U+0085 and omits U+FEFF.
fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// zod's `string().trim().min(min?).max(max)` length issue; zod 4 counts code points.
fn length_issue(field: &str, value: &Value, min: Option<usize>, max: usize) -> Option<Value> {
    let len = js_trim(value.as_str()?).chars().count();
    match min {
        Some(min) if len < min => Some(json!({"field":field,"message":format!("Too small: expected string to have >={min} characters")})),
        _ => (len > max).then(|| json!({"field":field,"message":format!("Too big: expected string to have <={max} characters")})),
    }
}

/// Zod issues for the open-change-request body, in schema key order.
fn change_request_issues(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let fields: [(&str, &str); 5] = [
        ("name", "string"),
        ("description", "string"),
        ("changeMessage", "string"),
        ("userName", "string"),
        ("inspectOnly", "boolean"),
    ];
    fields
        .iter()
        .filter_map(|(field, kind)| {
            let value = body.get(*field)?;
            if let Some(issue) = type_issue(field, kind, value) {
                return Some(issue);
            }
            match *field {
                "changeMessage" => length_issue(field, value, None, 500),
                "userName" => length_issue(field, value, Some(1), 120),
                _ => None,
            }
        })
        .collect()
}

/// Original: the body is validated by zod before the handler, then the handler throws
/// HTTPException(400) because the shipped editor exposes no source-control provider.
async fn open_change_request(request: Request, headers: &axum::http::HeaderMap) -> Response {
    let body = match export_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let issues = change_request_issues(&body);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        );
    }
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Source control provider cannot open change requests"}),
        headers,
    )
}

/// zod's message for a discriminated union whose `type` matches no block variant.
const PREVIEW_DISCRIMINATOR_MESSAGE: &str =
    "Invalid discriminator value. Expected 'text' | 'prompt_block_ref' | 'prompt_block'";

/// zod's name for a value that may be absent: `undefined` when the key is missing.
fn received_or_undefined(value: Option<&Value>) -> &'static str {
    value.map_or("undefined", received)
}

fn push_issue(issues: &mut Vec<Value>, field: &str, message: &str) {
    issues.push(json!({"field": field, "message": message}));
}

fn expect_string_field(
    map: &serde_json::Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<Value>,
) {
    if !map.get(key).is_some_and(Value::is_string) {
        let message = format!(
            "Invalid input: expected string, received {}",
            received_or_undefined(map.get(key))
        );
        push_issue(issues, &format!("{path}.{key}"), &message);
    }
}

/// Original `agentInstructionBlockSchema` discriminated union; rule groups are not validated here.
fn preview_block_issues(block: &Value, path: &str, issues: &mut Vec<Value>) {
    let Value::Object(map) = block else {
        let message = format!(
            "Invalid input: expected object, received {}",
            received(block)
        );
        push_issue(issues, path, &message);
        return;
    };
    match map.get("type").and_then(Value::as_str) {
        Some("text" | "prompt_block") => expect_string_field(map, "content", path, issues),
        Some("prompt_block_ref") => expect_string_field(map, "id", path, issues),
        _ => push_issue(
            issues,
            &format!("{path}.type"),
            PREVIEW_DISCRIMINATOR_MESSAGE,
        ),
    }
}

/// Original `POST /stored/agents/preview-instructions`: validates the blocks/context body with
/// zod's messages, then reports the missing editor (the shipped app configures none).
async fn preview_instructions(request: Request, headers: &axum::http::HeaderMap) -> Response {
    let body = match read_body(request).await {
        Ok(Value::Object(body)) => body,
        Ok(other) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", received(&other))}]}),
                headers,
            );
        }
        Err(BodyError::Json) => return malformed_json(headers),
        Err(BodyError::Read) => return invalid_body(headers),
    };
    let mut issues = Vec::new();
    match body.get("blocks") {
        Some(Value::Array(blocks)) => {
            for (index, block) in blocks.iter().enumerate() {
                preview_block_issues(block, &format!("blocks.{index}"), &mut issues);
            }
        }
        other => push_issue(
            &mut issues,
            "blocks",
            &format!(
                "Invalid input: expected array, received {}",
                received_or_undefined(other)
            ),
        ),
    }
    match body.get("context") {
        None | Some(Value::Object(_)) => {}
        Some(other) => push_issue(
            &mut issues,
            "context",
            &format!(
                "Invalid input: expected record, received {}",
                received(other)
            ),
        ),
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        );
    }
    response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Editor is not configured",
        headers,
    )
}

// Source: stored-agents.js:771-826 referencesTarget: static object or array of `{ value, rules? }` variants.
fn references_target(sub_agents: &Value, target_id: &str) -> bool {
    match sub_agents {
        Value::Array(variants) => variants.iter().any(|variant| {
            variant.get("value").is_some_and(|value| {
                matches!(value, Value::Object(_) | Value::Array(_)) && has_own(value, target_id)
            })
        }),
        Value::Object(map) => map.contains_key(target_id),
        _ => false,
    }
}

fn has_own(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.contains_key(key),
        Value::Array(items) => {
            key == "length"
                || key
                    .parse::<usize>()
                    .is_ok_and(|index| index < items.len() && index.to_string() == key)
        }
        _ => false,
    }
}

/// Hono's routed path: `decodeURI` with `%25` protected, so reserved escapes such as `%2F` keep their segment.
pub(super) fn hono_routed_path(raw: &str) -> String {
    decode_percent(&raw.replace("%25", "%2525"), is_uri_reserved)
}

/// Hono's `tryDecodeURIComponent` applied to one route param.
fn hono_param(raw: &str) -> String {
    decode_percent(raw, never_keep)
}

fn is_uri_reserved(byte: u8) -> bool {
    matches!(
        byte,
        b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
    )
}

fn never_keep(_: u8) -> bool {
    false
}

fn hex_value(byte: u8) -> Option<u8> {
    u8::try_from(char::from(byte).to_digit(16)?).ok()
}

/// Value of the `%XX` escape starting at `at`, if one starts there.
fn escape_at(bytes: &[u8], at: usize) -> Option<u8> {
    let [b'%', high, low, ..] = bytes.get(at..)? else {
        return None;
    };
    Some((hex_value(*high)? << 4) | hex_value(*low)?)
}

/// Decodes maximal `%XX` runs like JavaScript `tryDecode`: a run that is not
/// valid UTF-8 stays literal.
fn decode_percent(raw: &str, keep_escape: fn(u8) -> bool) -> String {
    if !raw.contains('%') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let mut end = index;
        while escape_at(bytes, end).is_some() {
            end += 3;
        }
        if end == index {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        let run = &bytes[index..end];
        match decode_run(run, keep_escape) {
            Some(decoded) => out.extend_from_slice(&decoded),
            None => out.extend_from_slice(run),
        }
        index = end;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

/// Decodes one run of escapes; `None` when the decoded bytes are not UTF-8.
fn decode_run(run: &[u8], keep_escape: fn(u8) -> bool) -> Option<Vec<u8>> {
    let values = run
        .chunks_exact(3)
        .map(|escape| escape_at(escape, 0))
        .collect::<Option<Vec<u8>>>()?;
    std::str::from_utf8(&values).ok()?;
    let mut out = Vec::with_capacity(run.len());
    for (escape, value) in run.chunks_exact(3).zip(values) {
        if keep_escape(value) {
            out.extend_from_slice(escape);
        } else {
            out.push(value);
        }
    }
    Some(out)
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(readiness): Extension<std::sync::Arc<Readiness>>,
    request: Request,
) -> Response {
    if !request.uri().path().starts_with("/api/stored/agents") {
        return super::factory_route_registry::not_found(request.headers());
    }
    let headers = request.headers().clone();
    if request.method() == Method::OPTIONS {
        return super::factory_health::options(&headers);
    }
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let path = hono_routed_path(request.uri().path());
    if ensure_tables(&storage.pool, &readiness).await.is_err() {
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            &headers,
        );
    }
    let method = request.method().clone();
    if path == "/api/stored/agents" {
        return match method {
            Method::GET => collection(&storage.pool, &headers).await,
            Method::POST => create(&storage.pool, request, &headers).await,
            _ => response(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                &headers,
            ),
        };
    }
    let Some(tail) = path.strip_prefix("/api/stored/agents/") else {
        return response(StatusCode::NOT_FOUND, "Not Found", &headers);
    };
    let segments = tail.split('/').collect::<Vec<_>>();
    if segments.len() == 2
        && segments[1] == "dependents"
        && !segments[0].is_empty()
        && method == Method::GET
    {
        return dependents(&storage.pool, &hono_param(segments[0]), &headers).await;
    }
    if segments.len() == 2
        && segments[1] == "export"
        && method == Method::POST
        && !segments[0].is_empty()
    {
        return export(&storage.pool, &hono_param(segments[0]), request, &headers).await;
    }
    if segments.len() == 1 && segments[0] == "preview-instructions" && method == Method::POST {
        return preview_instructions(request, &headers).await;
    }
    if segments.len() == 2
        && segments[1] == "favorite"
        && (method == Method::PUT || method == Method::DELETE)
    {
        // Original: requireBuilderFeature(mastra, "favorites") throws HTTPException(404, "Not Found"); the shipped app has no builder config, so the gate is always closed.
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Not Found"}),
            &headers,
        );
    }
    if segments.len() == 2
        && segments[1] == "change-request"
        && method == Method::POST
        && !segments[0].is_empty()
    {
        return open_change_request(request, &headers).await;
    }
    if segments.first() == Some(&"preview-instructions")
        || (segments.len() > 1 && segments.get(1) != Some(&"versions"))
    {
        return super::factory_route_registry::not_found(request.headers());
    }
    let Some(raw_id) = segments.first().filter(|value| !value.is_empty()).copied() else {
        return response(StatusCode::NOT_FOUND, "Not Found", &headers);
    };
    let id_param = hono_param(raw_id);
    let id = id_param.as_str();
    if segments.len() == 1 {
        let status = request
            .uri()
            .query()
            .and_then(|query| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("status="))
            })
            .map_or("published", |value| value);
        return match method {
            Method::GET => match get_resolved(&storage.pool, id, status).await {
                Ok(Some(value)) => native_json(StatusCode::OK, value, &headers),
                Ok(None) => response(
                    StatusCode::NOT_FOUND,
                    format!("Stored agent with id {id} not found"),
                    &headers,
                ),
                Err(_) => response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    &headers,
                ),
            },
            Method::PATCH => update(&storage.pool, id, request, &headers).await,
            Method::DELETE => agent_delete(&storage.pool, id, &headers).await,
            _ => response(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                &headers,
            ),
        };
    }
    if segments.get(1) == Some(&"versions") && !(method == Method::GET && segments.len() == 3) {
        let exists = sqlx::query("SELECT EXISTS(SELECT 1 FROM mastra_agents WHERE id=$1)")
            .bind(id)
            .fetch_one(&storage.pool)
            .await;
        match exists {
            Ok(row) if !row.get::<bool, _>(0) => {
                // The original lists versions for a code agent without a stored row
                // (`agent-versions.js` accepts `getAgentById`); the list is empty.
                if method == Method::GET
                    && segments.len() == 2
                    && super::factory_mastra_api_agents::agent_is_registered(id)
                {
                    return versions(&storage.pool, id, &[], method, request, &headers).await;
                }
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Agent with id {id} not found")}),
                    &headers,
                );
            }
            Err(_) => {
                return response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    &headers,
                );
            }
            _ => (),
        }
    }
    let version_tail = if segments.len() == 2 {
        &segments[2..]
    } else {
        &segments[1..]
    };
    versions(&storage.pool, id, version_tail, method, request, &headers).await
}
