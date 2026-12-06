//! Stored MCP-client, skill, workflow, and workspace routes.
//! Storage contracts: installed `@mastra/pg` domains and `@mastra/server` handlers.

use axum::{
    body::to_bytes,
    extract::{Extension, Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::{Original, ProjectReads, local_mutation_request, native_json, original};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

const BODY_LIMIT: usize = 1_048_576;

#[derive(Default)]
pub(super) struct Readiness(tokio::sync::OnceCell<()>);

async fn ensure_tables(pool: &PgPool, readiness: &Readiness) -> Result<(), sqlx::Error> {
    readiness
        .0
        .get_or_try_init(|| async {
            for ddl in [
                "CREATE TABLE IF NOT EXISTS mastra_mcp_clients (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
                "CREATE TABLE IF NOT EXISTS mastra_mcp_client_versions (id TEXT PRIMARY KEY NOT NULL,\"mcpClientId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,servers JSONB NOT NULL,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
                "CREATE TABLE IF NOT EXISTS mastra_workspaces (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
"CREATE TABLE IF NOT EXISTS mastra_workspace_versions (id TEXT PRIMARY KEY NOT NULL,\"workspaceId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,filesystem JSONB,sandbox JSONB,mounts JSONB,search JSONB,skills JSONB,tools JSONB,\"autoSync\" BOOLEAN,\"operationTimeout\" INTEGER,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
                "CREATE TABLE IF NOT EXISTS mastra_skills (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,visibility TEXT,\"favoriteCount\" INTEGER DEFAULT 0,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
                "CREATE TABLE IF NOT EXISTS mastra_skill_versions (id TEXT PRIMARY KEY NOT NULL,\"skillId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT NOT NULL,instructions TEXT NOT NULL,license TEXT,compatibility JSONB,source JSONB,\"references\" JSONB,scripts JSONB,assets JSONB,files JSONB,metadata JSONB,tree JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
                "CREATE TABLE IF NOT EXISTS mastra_workflow_definitions (id TEXT PRIMARY KEY NOT NULL,description TEXT,metadata JSONB,\"inputSchema\" JSONB NOT NULL,\"outputSchema\" JSONB NOT NULL,\"stateSchema\" JSONB,\"requestContextSchema\" JSONB,graph JSONB NOT NULL,schedule JSONB,status TEXT NOT NULL,source TEXT NOT NULL,\"authorId\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
                "CREATE TABLE IF NOT EXISTS mastra_favorites (\"userId\" TEXT NOT NULL,\"entityType\" TEXT NOT NULL,\"entityId\" TEXT NOT NULL,\"createdAt\" TIMESTAMP NOT NULL,PRIMARY KEY (\"userId\",\"entityType\",\"entityId\"))",
                "CREATE TABLE IF NOT EXISTS mastra_skill_blobs (hash TEXT PRIMARY KEY NOT NULL,content TEXT NOT NULL,size INTEGER NOT NULL,\"mimeType\" TEXT,\"createdAt\" TIMESTAMP NOT NULL)",
            ] {
                sqlx::query(ddl).execute(pool).await?;
            }
            Ok(())
        })
        .await
        .map(|_| ())
}

fn err(status: StatusCode, message: impl Into<String>, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message.into()}), headers)
}

fn body_error(headers: &HeaderMap, malformed: bool) -> Response {
    let message = if malformed {
        "Expected property name or '}' in JSON at position 1 (line 1 column 2)"
    } else {
        "Invalid input: expected object, received undefined"
    };
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":if malformed {"body"} else {"root"},"message":message}]}),
        headers,
    )
}

async fn body(request: Request) -> Result<Value, bool> {
    let bytes = to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| false)?;
    serde_json::from_slice(&bytes).map_err(|_| true)
}

fn query(uri: &axum::http::Uri, key: &str) -> Option<String> {
    form_urlencoded::parse(uri.query()?.as_bytes())
        .find_map(|(k, value)| (k == key).then(|| value.into_owned()))
}

fn slug(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            result.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !result.is_empty() {
            result.push('-');
            dash = true;
        }
    }
    result.trim_end_matches('-').to_owned()
}

fn obj() -> Value {
    Value::Object(Map::new())
}

fn value(row: &sqlx::postgres::PgRow, column: &str) -> Value {
    row.get::<Value, _>(column)
}

fn strip(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for field in fields {
            object.remove(*field);
        }
    }
}

fn strip_nulls(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for field in fields {
            if object.get(*field).is_some_and(Value::is_null) {
                object.remove(*field);
            }
        }
    }
}

fn merge(parent: &mut Value, version: &Value, fields: &[&str]) {
    if let (Some(parent), Some(version)) = (parent.as_object_mut(), version.as_object()) {
        for field in fields {
            if let Some(value) = version.get(*field)
                && !value.is_null()
            {
                parent.insert((*field).to_owned(), value.clone());
            }
        }
    }
}
fn set_resolved_version_id(parent: &mut Value, version: &Value) {
    if let (Some(parent), Some(id)) = (parent.as_object_mut(), version.get("id")) {
        parent.insert("resolvedVersionId".to_owned(), id.clone());
    }
}

fn copy_nullable(parent: &mut Value, source: &Value, field: &str) {
    if let (Some(parent), Some(value)) = (parent.as_object_mut(), source.get(field)) {
        parent.insert(field.to_owned(), value.clone());
    }
}

fn zod_type(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn field_issue(field: &str, expected: &str, value: Option<&Value>) -> Value {
    json!({"field":field,"message":format!("Invalid input: expected {expected}, received {}",zod_type(value))})
}

fn invalid_request_body(headers: &HeaderMap, issues: Vec<Value>) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":issues}),
        headers,
    )
}

fn query_num(uri: &axum::http::Uri, key: &str, default: i64) -> i64 {
    query(uri, key)
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(default)
}

fn pagination_with_default(uri: &axum::http::Uri, default_per_page: i64) -> (i64, i64) {
    (
        query_num(uri, "page", 0).max(0),
        query_num(uri, "perPage", default_per_page).clamp(0, 100),
    )
}

fn pagination(uri: &axum::http::Uri) -> (i64, i64) {
    pagination_with_default(uri, 100)
}

async fn get_record(pool: &PgPool, sql: &str, id: &str) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query(sql)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(|row| value(&row, "record")))
}

async fn version_record(
    pool: &PgPool,
    sql: &str,
    parent_id: &str,
    version_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query(sql)
        .bind(parent_id)
        .bind(version_id)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(|row| value(&row, "record")))
}

fn response_version(mut version: Value, optional: &[&str]) -> Value {
    strip(&mut version, &["createdAtZ"]);
    strip_nulls(&mut version, optional);
    version
}

async fn resolved_mcp(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(c) AS parent,to_jsonb(v) AS version FROM mastra_mcp_clients c LEFT JOIN mastra_mcp_client_versions v ON v.id=COALESCE(c.\"activeVersionId\",(SELECT x.id FROM mastra_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE c.id=$1")
        .bind(id).fetch_optional(pool).await?;
    Ok(row.map(|row| {
        let mut parent = value(&row, "parent");
        let version = value(&row, "version");
        merge(&mut parent, &version, &["name", "description", "servers"]);
        set_resolved_version_id(&mut parent, &version);
        strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
        strip_nulls(&mut parent, &["metadata", "description"]);
        parent
    }))
}

async fn create_mcp_version(
    pool: &PgPool,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let row = sqlx::query("INSERT INTO mastra_mcp_client_versions (id,\"mcpClientId\",\"versionNumber\",name,description,servers,\"changedFields\",\"changeMessage\",\"createdAt\") VALUES (gen_random_uuid()::text,$1,COALESCE((SELECT MAX(\"versionNumber\")+1 FROM mastra_mcp_client_versions WHERE \"mcpClientId\"=$1),1),COALESCE($2::jsonb->>'name',''),$2::jsonb->>'description',COALESCE($2::jsonb->'servers','{}'::jsonb),$3,$4,now()) RETURNING to_jsonb(mastra_mcp_client_versions.*) AS record")
        .bind(id).bind(config).bind(changed).bind(message).fetch_one(pool).await?;
    Ok(response_version(
        value(&row, "record"),
        &["description", "changedFields", "changeMessage"],
    ))
}

async fn list_versions_mcp(pool: &PgPool, id: &str) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query("SELECT to_jsonb(v) AS record FROM mastra_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 ORDER BY v.\"versionNumber\" DESC")
        .bind(id).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            response_version(
                value(&row, "record"),
                &["description", "changedFields", "changeMessage"],
            )
        })
        .collect())
}

async fn collection_mcp(pool: &PgPool, uri: &axum::http::Uri, headers: &HeaderMap) -> Response {
    let status = query(uri, "status").unwrap_or_else(|| "published".to_owned());
    let (page, per_page) = pagination(uri);
    let rows = match sqlx::query("SELECT to_jsonb(c) AS parent,to_jsonb(v) AS version FROM mastra_mcp_clients c LEFT JOIN mastra_mcp_client_versions v ON v.id=COALESCE(c.\"activeVersionId\",(SELECT x.id FROM mastra_mcp_client_versions x WHERE x.\"mcpClientId\"=c.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE c.status=$1 ORDER BY c.\"createdAt\" DESC OFFSET $2 LIMIT $3")
        .bind(&status).bind(page * per_page).bind(per_page).fetch_all(pool).await {
        Ok(rows) => rows,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers),
    };
    let total = match sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM mastra_mcp_clients WHERE status=$1",
    )
    .bind(&status)
    .fetch_one(pool)
    .await
    {
        Ok(total) => total,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let clients = rows
        .into_iter()
        .map(|row| {
            let mut parent = value(&row, "parent");
            let version = value(&row, "version");
            merge(&mut parent, &version, &["name", "description", "servers"]);
            set_resolved_version_id(&mut parent, &version);
            strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
            strip_nulls(&mut parent, &["metadata", "description"]);
            parent
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"mcpClients":clients,"total":total,"page":page,"perPage":per_page,"hasMore":(page+1)*per_page<total}),
        headers,
    )
}

async fn create_mcp(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match body(request).await {
        Ok(value) if value.is_object() => value,
        Ok(_) => return body_error(headers, false),
        Err(malformed) => return body_error(headers, malformed),
    };
    let name = config.get("name").and_then(Value::as_str);
    let servers = config.get("servers");
    let issues = [
        name.is_none()
            .then(|| field_issue("name", "string", config.get("name"))),
        (!servers.is_some_and(Value::is_object)).then(|| field_issue("servers", "record", servers)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let Some(name) = name else {
        return invalid_request_body(
            headers,
            vec![field_issue("name", "string", config.get("name"))],
        );
    };
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive MCP client ID from name",
            headers,
        );
    }
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_mcp_clients WHERE id=$1)",
    )
    .bind(&id)
    .fetch_one(pool)
    .await
    {
        Ok(value) => value,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if exists {
        return err(
            StatusCode::CONFLICT,
            format!("MCP client with id {id} already exists"),
            headers,
        );
    }
    let parent = sqlx::query("INSERT INTO mastra_mcp_clients (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\") VALUES ($1,'draft',$2,$3,now(),now()) RETURNING to_jsonb(mastra_mcp_clients.*) AS record")
        .bind(&id).bind(config.get("authorId").and_then(Value::as_str)).bind(config.get("metadata").cloned()).fetch_one(pool).await;
    if parent.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    let changed = json!(["name", "description", "servers"]);
    if create_mcp_version(pool, &id, &config, changed, Some("Initial version"))
        .await
        .is_err()
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match resolved_mcp(pool, &id).await {
        Ok(Some(client)) => native_json(StatusCode::OK, client, headers),
        Ok(None) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn update_mcp(pool: &PgPool, id: &str, request: Request, headers: &HeaderMap) -> Response {
    let changes = match body(request).await {
        Ok(value) if value.is_object() => value,
        Ok(_) => return body_error(headers, false),
        Err(malformed) => return body_error(headers, malformed),
    };
    let Some(mut current) = (match resolved_mcp(pool, id).await {
        Ok(value) => value,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }) else {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored MCP client with id {id} not found"),
            headers,
        );
    };
    let mut config = obj();
    for field in ["name", "description", "servers"] {
        if let Some(value) = current.get(field) {
            config[field] = value.clone();
        }
    }
    let mut changed_fields = Vec::new();
    for field in ["name", "description", "servers"] {
        if let Some(value) = changes.get(field) {
            if config.get(field) != Some(value) {
                changed_fields.push(field);
            }
            config[field] = value.clone();
        }
    }
    for field in ["authorId", "metadata"] {
        if let Some(value) = changes.get(field) {
            current[field] = value.clone();
        }
    }
    if changed_fields.is_empty() {
        if sqlx::query("UPDATE mastra_mcp_clients SET \"authorId\"=COALESCE($2,\"authorId\"),metadata=COALESCE($3,metadata),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(changes.get("authorId").and_then(Value::as_str)).bind(changes.get("metadata")).execute(pool).await.is_err() { return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers); }
    } else {
        let changed = serde_json::to_value(&changed_fields).unwrap_or_else(|_| json!([]));
        if create_mcp_version(pool, id, &config, changed, Some("Auto-saved after edit"))
            .await
            .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
        if sqlx::query("UPDATE mastra_mcp_clients SET \"authorId\"=COALESCE($2,\"authorId\"),metadata=COALESCE($3,metadata),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(changes.get("authorId").and_then(Value::as_str)).bind(changes.get("metadata")).execute(pool).await.is_err() { return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers); }
    }
    match resolved_mcp(pool, id).await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        Ok(None) => err(
            StatusCode::NOT_FOUND,
            format!("Stored MCP client with id {id} not found"),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn delete_mcp(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let result = async {
        sqlx::query("DELETE FROM mastra_mcp_client_versions WHERE \"mcpClientId\"=$1")
            .bind(id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM mastra_mcp_clients WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
    }
    .await;
    match result {
        Ok(result) if result.rows_affected() > 0 => native_json(
            StatusCode::OK,
            json!({"success":true,"message":format!("MCP client {id} deleted successfully")}),
            headers,
        ),
        Ok(_) => err(
            StatusCode::NOT_FOUND,
            format!("Stored MCP client with id {id} not found"),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn mcp_versions(
    pool: &PgPool,
    id: &str,
    segments: &[&str],
    method: Method,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    if !matches!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM mastra_mcp_clients WHERE id=$1)"
        )
        .bind(id)
        .fetch_one(pool)
        .await,
        Ok(true)
    ) {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored MCP client with id {id} not found"),
            headers,
        );
    }
    if segments.len() == 2 && segments[1] == "versions" && method == Method::GET {
        let uri = request.uri().clone();
        let (page, per_page) = pagination_with_default(&uri, 20);
        let versions = match list_versions_mcp(pool, id).await {
            Ok(values) => values,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let total = versions.len() as i64;
        let page_values = versions
            .into_iter()
            .skip((page * per_page) as usize)
            .take(per_page as usize)
            .collect::<Vec<_>>();
        return native_json(
            StatusCode::OK,
            json!({"versions":page_values,"total":total,"page":page,"perPage":per_page,"hasMore":(page+1)*per_page<total}),
            headers,
        );
    }
    if segments.len() == 3
        && segments[1] == "versions"
        && segments[2] == "compare"
        && method == Method::GET
    {
        let uri = request.uri();
        let (Some(from), Some(to)) = (query(uri, "from"), query(uri, "to")) else {
            return err(
                StatusCode::BAD_REQUEST,
                "Missing required query parameters: from and to",
                headers,
            );
        };
        let versions = match list_versions_mcp(pool, id).await {
            Ok(values) => values,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let find = |key: &str| {
            versions.iter().find(|version| {
                version.get("id").and_then(Value::as_str) == Some(key)
                    || version
                        .get("versionNumber")
                        .and_then(Value::as_i64)
                        .is_some_and(|number| format!("v{number}") == key)
            })
        };
        let (Some(a), Some(b)) = (find(&from), find(&to)) else {
            return err(StatusCode::NOT_FOUND, "Version not found", headers);
        };
        let mut diffs = Vec::new();
        for field in ["name", "description", "servers"] {
            if a.get(field) != b.get(field) {
                diffs.push(json!({"field":field,"previousValue":a.get(field).cloned().unwrap_or(Value::Null),"currentValue":b.get(field).cloned().unwrap_or(Value::Null)}));
            }
        }
        return native_json(
            StatusCode::OK,
            json!({"fromVersion":a,"toVersion":b,"diffs":diffs}),
            headers,
        );
    }
    if segments.len() == 2 && segments[1] == "versions" && method == Method::POST {
        let config = match resolved_mcp(pool, id).await {
            Ok(Some(value)) => value,
            Ok(None) => {
                return err(
                    StatusCode::NOT_FOUND,
                    format!("Stored MCP client with id {id} not found"),
                    headers,
                );
            }
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let b = match body(request).await {
            Ok(value) if value.is_object() => value,
            Ok(_) => return body_error(headers, false),
            Err(malformed) => return body_error(headers, malformed),
        };
        let version = match create_mcp_version(
            pool,
            id,
            &config,
            json!([]),
            b.get("changeMessage").and_then(Value::as_str),
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        return native_json(StatusCode::OK, version, headers);
    }
    if segments.len() == 3 && segments[1] == "versions" && method == Method::DELETE {
        let version_id = segments[2];
        let Some(version)= (match version_record(pool,"SELECT to_jsonb(v) AS record FROM mastra_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",id,version_id).await { Ok(value)=>value,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers) }) else { return err(StatusCode::NOT_FOUND,format!("Version with id {version_id} not found"),headers); };
        let active = sqlx::query_scalar::<_, bool>(
            "SELECT \"activeVersionId\"=$2 FROM mastra_mcp_clients WHERE id=$1",
        )
        .bind(id)
        .bind(version_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        if active {
            return err(
                StatusCode::BAD_REQUEST,
                "Cannot delete the active version. Activate a different version first.",
                headers,
            );
        }
        let result = sqlx::query(
            "DELETE FROM mastra_mcp_client_versions WHERE \"mcpClientId\"=$1 AND id=$2",
        )
        .bind(id)
        .bind(version_id)
        .execute(pool)
        .await;
        return match result {
            Ok(_) => native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} deleted successfully",version.get("versionNumber").and_then(Value::as_i64).unwrap_or_default())}),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if segments.len() == 4
        && segments[1] == "versions"
        && matches!(segments[3], "activate" | "restore")
        && method == Method::POST
    {
        let version_id = segments[2];
        let Some(version)= (match version_record(pool,"SELECT to_jsonb(v) AS record FROM mastra_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",id,version_id).await { Ok(value)=>value,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers) }) else { return err(StatusCode::NOT_FOUND,format!("Version with id {version_id} not found for MCP client {id}"),headers); };
        if segments[3] == "activate" {
            if sqlx::query("UPDATE mastra_mcp_clients SET status='published',\"activeVersionId\"=$2,\"updatedAt\"=now() WHERE id=$1").bind(id).bind(version_id).execute(pool).await.is_err() { return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers); }
            return native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Version {} is now active",version.get("versionNumber").and_then(Value::as_i64).unwrap_or_default()),"activeVersionId":version_id}),
                headers,
            );
        }
        let mut config = obj();
        for field in ["name", "description", "servers"] {
            if let Some(value) = version.get(field) {
                config[field] = value.clone();
            }
        }
        let latest = match list_versions_mcp(pool, id).await {
            Ok(values) => values.into_iter().next(),
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        let mut changed = Vec::new();
        if let Some(latest) = latest {
            for field in ["name", "description", "servers"] {
                if latest.get(field) != config.get(field) {
                    changed.push(field);
                }
            }
        }
        let message = format!(
            "Restored from version {}",
            version
                .get("versionNumber")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        );
        let changed = serde_json::to_value(changed).unwrap_or_else(|_| json!([]));
        return match create_mcp_version(pool, id, &config, changed, Some(&message)).await {
            Ok(value) => native_json(StatusCode::OK, value, headers),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if segments.len() == 3 && segments[1] == "versions" && method == Method::GET {
        return match version_record(pool,"SELECT to_jsonb(v) AS record FROM mastra_mcp_client_versions v WHERE v.\"mcpClientId\"=$1 AND v.id=$2",id,segments[2]).await { Ok(Some(value))=>native_json(StatusCode::OK,response_version(value,&["description","changedFields","changeMessage"]),headers),Ok(None)=>err(StatusCode::NOT_FOUND,format!("Version with id {} not found",segments[2]),headers),Err(_)=>err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers) };
    }
    err(StatusCode::NOT_FOUND, "Not Found", headers)
}

// Source branches: stored-mcp-clients.js:22-190; mcp-client-versions.js:1-276.
async fn mcp(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/mcp-clients").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_mcp(pool, request.uri(), headers).await,
            Method::POST => create_mcp(pool, request, headers).await,
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let segments = tail.trim_start_matches('/').split('/').collect::<Vec<_>>();
    if segments.first() == Some(&"") {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    let id = segments[0];
    if segments.len() > 1 && segments[1] == "versions" {
        return mcp_versions(pool, id, &segments, method, request, headers).await;
    }
    if segments.len() != 1 {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => match resolved_mcp(pool, id).await {
            Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Stored MCP client with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        },
        Method::PATCH => update_mcp(pool, id, request, headers).await,
        Method::DELETE => delete_mcp(pool, id, headers).await,
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
    }
}

async fn resolved_workspace(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row=sqlx::query("SELECT to_jsonb(w) AS parent,to_jsonb(v) AS version FROM mastra_workspaces w LEFT JOIN mastra_workspace_versions v ON v.id=COALESCE(w.\"activeVersionId\",(SELECT x.id FROM mastra_workspace_versions x WHERE x.\"workspaceId\"=w.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE w.id=$1").bind(id).fetch_optional(pool).await?;
    Ok(row.map(|row| {
        let mut parent = value(&row, "parent");
        let version = value(&row, "version");
        merge(
            &mut parent,
            &version,
            &[
                "name",
                "description",
                "filesystem",
                "sandbox",
                "mounts",
                "search",
                "skills",
                "tools",
                "autoSync",
                "operationTimeout",
            ],
        );
        copy_nullable(&mut parent, &version, "description");
        set_resolved_version_id(&mut parent, &version);
        strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
        strip_nulls(&mut parent, &["metadata"]);
        if parent.get("autoSync").is_none_or(Value::is_null) {
            parent["autoSync"] = json!(false);
        }
        parent
    }))
}

async fn create_workspace_version(
    pool: &PgPool,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let row=sqlx::query("INSERT INTO mastra_workspace_versions (id,\"workspaceId\",\"versionNumber\",name,description,filesystem,sandbox,mounts,search,skills,tools,\"autoSync\",\"operationTimeout\",\"changedFields\",\"changeMessage\",\"createdAt\") VALUES (gen_random_uuid()::text,$1,COALESCE((SELECT MAX(\"versionNumber\")+1 FROM mastra_workspace_versions WHERE \"workspaceId\"=$1),1),COALESCE($2::jsonb->>'name',''),$2::jsonb->>'description',$2::jsonb->'filesystem',$2::jsonb->'sandbox',$2::jsonb->'mounts',$2::jsonb->'search',$2::jsonb->'skills',$2::jsonb->'tools',COALESCE(($2::jsonb->>'autoSync')::boolean,false),($2::jsonb->>'operationTimeout')::integer,$3,$4,now()) RETURNING to_jsonb(mastra_workspace_versions.*) AS record").bind(id).bind(config).bind(changed).bind(message).fetch_one(pool).await?;
    Ok(response_version(
        value(&row, "record"),
        &[
            "description",
            "filesystem",
            "sandbox",
            "mounts",
            "search",
            "skills",
            "tools",
            "autoSync",
            "operationTimeout",
            "changedFields",
            "changeMessage",
        ],
    ))
}

async fn collection_workspace(
    pool: &PgPool,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
) -> Response {
    let (page, per_page) = pagination(uri);
    let rows=match sqlx::query("SELECT to_jsonb(w) AS parent,to_jsonb(v) AS version FROM mastra_workspaces w LEFT JOIN mastra_workspace_versions v ON v.id=COALESCE(w.\"activeVersionId\",(SELECT x.id FROM mastra_workspace_versions x WHERE x.\"workspaceId\"=w.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) ORDER BY w.\"createdAt\" DESC OFFSET $1 LIMIT $2").bind(page*per_page).bind(per_page).fetch_all(pool).await{Ok(v)=>v,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)};
    let total = match sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM mastra_workspaces")
        .fetch_one(pool)
        .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let workspaces = rows
        .into_iter()
        .map(|row| {
            let mut parent = value(&row, "parent");
            let version = value(&row, "version");
            merge(
                &mut parent,
                &version,
                &[
                    "name",
                    "description",
                    "filesystem",
                    "sandbox",
                    "mounts",
                    "search",
                    "skills",
                    "tools",
                    "autoSync",
                    "operationTimeout",
                ],
            );
            strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
            strip_nulls(
                &mut parent,
                &[
                    "activeVersionId",
                    "authorId",
                    "metadata",
                    "description",
                    "filesystem",
                    "sandbox",
                    "mounts",
                    "search",
                    "skills",
                    "tools",
                    "autoSync",
                    "operationTimeout",
                ],
            );
            if parent.get("autoSync").is_none_or(Value::is_null) {
                parent["autoSync"] = json!(false);
            }
            parent["runtimeRegistered"] = json!(false);
            parent
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"workspaces":workspaces,"total":total,"page":page,"perPage":per_page,"hasMore":(page+1)*per_page<total}),
        headers,
    )
}

async fn create_workspace(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match body(request).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return body_error(headers, false),
        Err(m) => return body_error(headers, m),
    };
    let Some(name) = config.get("name").and_then(Value::as_str) else {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive workspace ID from name",
            headers,
        );
    }
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workspaces WHERE id=$1)",
    )
    .bind(&id)
    .fetch_one(pool)
    .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if exists {
        return err(
            StatusCode::CONFLICT,
            format!("Workspace with id {id} already exists"),
            headers,
        );
    }
    let author_id = config
        .get("authorId")
        .and_then(Value::as_str)
        .map_or("local", |author_id| author_id);
    if sqlx::query("INSERT INTO mastra_workspaces (id,status,\"authorId\",metadata,\"createdAt\",\"updatedAt\") VALUES ($1,'draft',$2,$3,now(),now())").bind(&id).bind(author_id).bind(config.get("metadata")).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    if create_workspace_version(
        pool,
        &id,
        &config,
        json!([
            "name",
            "description",
            "filesystem",
            "sandbox",
            "mounts",
            "search",
            "skills",
            "tools",
            "autoSync",
            "operationTimeout"
        ]),
        Some("Initial version"),
    )
    .await
    .is_err()
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match resolved_workspace(pool, &id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
        Ok(None) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn update_workspace(
    pool: &PgPool,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let changes = match body(request).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return body_error(headers, false),
        Err(m) => return body_error(headers, m),
    };
    let Some(current) = (match resolved_workspace(pool, id).await {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }) else {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        );
    };
    let fields = [
        "name",
        "description",
        "filesystem",
        "sandbox",
        "mounts",
        "search",
        "skills",
        "tools",
        "autoSync",
        "operationTimeout",
    ];
    let mut config = obj();
    for field in fields {
        if let Some(v) = current.get(field) {
            config[field] = v.clone();
        }
    }
    let mut changed = Vec::new();
    for field in fields {
        if let Some(v) = changes.get(field) {
            if config.get(field) != Some(v) {
                changed.push(field)
            }
            config[field] = v.clone();
        }
    }
    if !changed.is_empty() {
        let msg = format!("Updated {}", changed.join(", "));
        if create_workspace_version(
            pool,
            id,
            &config,
            serde_json::to_value(changed).unwrap_or_else(|_| json!([])),
            Some(&msg),
        )
        .await
        .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    if sqlx::query("UPDATE mastra_workspaces SET metadata=COALESCE($2,metadata),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(changes.get("metadata")).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    match resolved_workspace(pool, id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
        Ok(None) => err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

// Source branches: stored-workspaces.js:32-136, 138-193, 195-232.
async fn delete_workspace(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workspaces WHERE id=$1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !exists {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored workspace with id {id} not found"),
            headers,
        );
    }
    let result = async {
        sqlx::query("DELETE FROM mastra_workspace_versions WHERE \"workspaceId\"=$1")
            .bind(id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM mastra_workspaces WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
    }
    .await;
    if result.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"message":format!("Workspace {id} deleted successfully")}),
        headers,
    )
}

// Source branches: stored-workspaces.js:32-136, 138-193, 195-232.
async fn workspaces(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/workspaces").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_workspace(pool, request.uri(), headers).await,
            Method::POST => create_workspace(pool, request, headers).await,
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let id = tail.trim_start_matches('/');
    if id.contains('/') || id.is_empty() {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => match resolved_workspace(pool, id).await {
            Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Stored workspace with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        },
        Method::PATCH => update_workspace(pool, id, request, headers).await,
        Method::DELETE => delete_workspace(pool, id, headers).await,
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
    }
}

async fn resolved_skill(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row=sqlx::query("SELECT to_jsonb(s) AS parent,to_jsonb(v) AS version FROM mastra_skills s LEFT JOIN mastra_skill_versions v ON v.id=COALESCE(s.\"activeVersionId\",(SELECT x.id FROM mastra_skill_versions x WHERE x.\"skillId\"=s.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE s.id=$1").bind(id).fetch_optional(pool).await?;
    Ok(row.map(|row| {
        let mut parent = value(&row, "parent");
        let version = value(&row, "version");
        merge(
            &mut parent,
            &version,
            &[
                "name",
                "description",
                "instructions",
                "license",
                "compatibility",
                "source",
                "references",
                "scripts",
                "assets",
                "files",
                "metadata",
                "tree",
            ],
        );
        copy_nullable(&mut parent, &version, "license");
        set_resolved_version_id(&mut parent, &version);
        strip(&mut parent, &["createdAtZ", "updatedAtZ", "favoriteCount"]);
        strip_nulls(
            &mut parent,
            &[
                "compatibility",
                "source",
                "references",
                "scripts",
                "assets",
                "files",
                "metadata",
            ],
        );
        parent
    }))
}
async fn create_skill_version(
    pool: &PgPool,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let row=sqlx::query("INSERT INTO mastra_skill_versions (id,\"skillId\",\"versionNumber\",name,description,instructions,license,compatibility,source,\"references\",scripts,assets,files,metadata,tree,\"changedFields\",\"changeMessage\",\"createdAt\") VALUES (gen_random_uuid()::text,$1,COALESCE((SELECT MAX(\"versionNumber\")+1 FROM mastra_skill_versions WHERE \"skillId\"=$1),1),COALESCE($2::jsonb->>'name',''),COALESCE($2::jsonb->>'description',''),COALESCE($2::jsonb->>'instructions',''),$2::jsonb->>'license',$2::jsonb->'compatibility',$2::jsonb->'source',$2::jsonb->'references',$2::jsonb->'scripts',$2::jsonb->'assets',$2::jsonb->'files',$2::jsonb->'metadata',$2::jsonb->'tree',$3,$4,now()) RETURNING to_jsonb(mastra_skill_versions.*) AS record").bind(id).bind(config).bind(changed).bind(message).fetch_one(pool).await?;
    Ok(response_version(
        value(&row, "record"),
        &[
            "license",
            "compatibility",
            "source",
            "references",
            "scripts",
            "assets",
            "files",
            "metadata",
            "tree",
            "changedFields",
            "changeMessage",
        ],
    ))
}

async fn collection_skill(pool: &PgPool, uri: &axum::http::Uri, headers: &HeaderMap) -> Response {
    let status = query(uri, "status");
    let author_id = query(uri, "authorId");
    let visibility = query(uri, "visibility");
    let (page, per_page) = pagination(uri);
    let rows=match sqlx::query("SELECT to_jsonb(s) AS parent,to_jsonb(v) AS version FROM mastra_skills s LEFT JOIN mastra_skill_versions v ON v.id=COALESCE(s.\"activeVersionId\",(SELECT x.id FROM mastra_skill_versions x WHERE x.\"skillId\"=s.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE ($1::text IS NULL OR s.status=$1) AND ($2::text IS NULL OR s.\"authorId\"=$2) AND ($3::text IS NULL OR s.visibility=$3) ORDER BY s.\"createdAt\" DESC OFFSET $4 LIMIT $5").bind(status.as_deref()).bind(author_id.as_deref()).bind(visibility.as_deref()).bind(page*per_page).bind(per_page).fetch_all(pool).await{Ok(v)=>v,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)};
    let total=match sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM mastra_skills WHERE ($1::text IS NULL OR status=$1) AND ($2::text IS NULL OR \"authorId\"=$2) AND ($3::text IS NULL OR visibility=$3)").bind(status.as_deref()).bind(author_id.as_deref()).bind(visibility.as_deref()).fetch_one(pool).await{Ok(v)=>v,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)};
    let skills = rows
        .into_iter()
        .map(|row| {
            let mut parent = value(&row, "parent");
            let version = value(&row, "version");
            merge(
                &mut parent,
                &version,
                &[
                    "name",
                    "description",
                    "instructions",
                    "license",
                    "compatibility",
                    "source",
                    "references",
                    "scripts",
                    "assets",
                    "files",
                    "metadata",
                    "tree",
                ],
            );
            copy_nullable(&mut parent, &version, "license");
            set_resolved_version_id(&mut parent, &version);
            strip(&mut parent, &["createdAtZ", "updatedAtZ", "favoriteCount"]);
            strip_nulls(
                &mut parent,
                &[
                    "compatibility",
                    "source",
                    "references",
                    "scripts",
                    "assets",
                    "files",
                    "metadata",
                ],
            );
            parent
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"skills":skills,"total":total,"page":page,"perPage":per_page,"hasMore":(page+1)*per_page<total}),
        headers,
    )
}

async fn create_skill(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match body(request).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return body_error(headers, false),
        Err(m) => return body_error(headers, m),
    };
    let Some(name) = config.get("name").and_then(Value::as_str) else {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    for field in ["description", "instructions"] {
        if !config.get(field).is_some_and(Value::is_string) {
            return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
        }
    }
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive skill ID from name",
            headers,
        );
    }
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_skills WHERE id=$1)",
    )
    .bind(&id)
    .fetch_one(pool)
    .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if exists {
        return err(
            StatusCode::CONFLICT,
            format!("Skill with id {id} already exists"),
            headers,
        );
    }
    let author_id = config
        .get("authorId")
        .and_then(Value::as_str)
        .map_or("local", |author_id| author_id);
    let visibility = config
        .get("visibility")
        .and_then(Value::as_str)
        .map_or("private", |visibility| visibility);
    if sqlx::query("INSERT INTO mastra_skills (id,status,\"authorId\",visibility,\"favoriteCount\",\"createdAt\",\"updatedAt\") VALUES ($1,'draft',$2,$3,0,now(),now())").bind(&id).bind(author_id).bind(visibility).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    if create_skill_version(
        pool,
        &id,
        &config,
        json!([
            "name",
            "description",
            "instructions",
            "license",
            "compatibility",
            "source",
            "references",
            "scripts",
            "assets",
            "files",
            "metadata",
            "tree"
        ]),
        Some("Initial version"),
    )
    .await
    .is_err()
    {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match resolved_skill(pool, &id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
        Ok(None) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn update_skill(pool: &PgPool, id: &str, request: Request, headers: &HeaderMap) -> Response {
    let changes = match body(request).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return body_error(headers, false),
        Err(m) => return body_error(headers, m),
    };
    let Some(current) = (match resolved_skill(pool, id).await {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }) else {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    };
    let fields = [
        "name",
        "description",
        "instructions",
        "license",
        "compatibility",
        "source",
        "references",
        "scripts",
        "assets",
        "files",
        "metadata",
    ];
    let mut config = obj();
    for field in fields {
        if let Some(v) = current.get(field) {
            config[field] = v.clone();
        }
    }
    if let Some(patch) = changes.get("metadata").and_then(Value::as_object) {
        let mut merged = match current.get("metadata").and_then(Value::as_object).cloned() {
            Some(value) => value,
            None => serde_json::Map::new(),
        };
        merged.extend(patch.clone());
        config["metadata"] = Value::Object(merged);
    }
    for field in fields {
        if field != "metadata"
            && let Some(value) = changes.get(field)
        {
            config[field] = value.clone();
        }
    }
    let mut changed = Vec::new();
    for field in fields {
        if changes.get(field).is_some() && current.get(field) != config.get(field) {
            changed.push(field)
        }
    }
    if !changed.is_empty() {
        let msg = format!("Updated {}", changed.join(", "));
        if create_skill_version(
            pool,
            id,
            &config,
            serde_json::to_value(changed).unwrap_or_else(|_| json!([])),
            Some(&msg),
        )
        .await
        .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let visibility = changes.get("visibility").and_then(Value::as_str).map(|v| {
        if current.get("authorId").is_none() {
            "public"
        } else {
            v
        }
    });
    if sqlx::query("UPDATE mastra_skills SET \"authorId\"=COALESCE($2,\"authorId\"),visibility=COALESCE($3,visibility),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(changes.get("authorId").and_then(Value::as_str)).bind(visibility).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    match resolved_skill(pool, id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
        Ok(None) => err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

// Source branches: stored-skills.js:51-151, 153-185, 187-238, 240-~298, delete and publish handlers; favorites: stored-skill-favorites.js.
async fn delete_skill(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let exists = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_skills WHERE id=$1)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !exists {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    }
    let result = async {
        sqlx::query(
            "DELETE FROM mastra_favorites WHERE \"entityType\"='skill' AND \"entityId\"=$1",
        )
        .bind(id)
        .execute(pool)
        .await?;
        sqlx::query("DELETE FROM mastra_skill_versions WHERE \"skillId\"=$1")
            .bind(id)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM mastra_skills WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
    }
    .await;
    if result.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"message":format!("Skill {id} deleted successfully")}),
        headers,
    )
}

fn normalize_absolute(path: &Path, base: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        base.join(path)
    };
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
        }
    }
    out
}

fn skill_mime(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "md" => Some("text/markdown"),
        "txt" => Some("text/plain"),
        "json" => Some("application/json"),
        "yaml" => Some("text/yaml"),
        "yml" => Some("text/yaml"),
        "sh" => Some("text/x-shellscript"),
        "py" => Some("text/x-python"),
        "js" => Some("text/javascript"),
        "ts" => Some("text/typescript"),
        "html" => Some("text/html"),
        "css" => Some("text/css"),
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "jpeg" => Some("image/jpeg"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn collect_skill_files(
    root: &Path,
    current: &Path,
    files: &mut Vec<(String, Vec<u8>)>,
) -> std::io::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_skill_files(root, &path, files)?
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            files.push((relative, fs::read(path)?));
        }
    }
    Ok(())
}

fn add_skill_file_node(nodes: &mut Vec<Value>, segments: &[&str], content: &str) {
    if segments.is_empty() {
        return;
    }
    if segments.len() == 1 {
        nodes.push(json!({"name":segments[0],"type":"file","content":content}));
        return;
    }
    let index = nodes
        .iter()
        .position(|node| {
            node.get("type").and_then(Value::as_str) == Some("folder")
                && node.get("name").and_then(Value::as_str) == Some(segments[0])
        })
        .unwrap_or_else(|| {
            nodes.push(json!({"name":segments[0],"type":"folder","children":[]}));
            nodes.len() - 1
        });
    if let Some(children) = nodes[index]
        .get_mut("children")
        .and_then(Value::as_array_mut)
    {
        add_skill_file_node(children, &segments[1..], content);
    }
}

fn sort_skill_file_nodes(nodes: &mut [Value]) {
    for node in nodes.iter_mut() {
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            sort_skill_file_nodes(children);
        }
    }
    nodes.sort_by(|left, right| {
        let left_is_file = left.get("type").and_then(Value::as_str) == Some("file");
        let right_is_file = right.get("type").and_then(Value::as_str) == Some("file");
        right_is_file.cmp(&left_is_file).then_with(|| {
            left.get("name")
                .and_then(Value::as_str)
                .cmp(&right.get("name").and_then(Value::as_str))
        })
    });
}

fn unquote_frontmatter(value: &str) -> String {
    let value = value.trim();
    if value.len() > 1
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn parse_skill_frontmatter(content: &str) -> (serde_json::Map<String, Value>, String) {
    let mut metadata = serde_json::Map::new();
    let Some(rest) = content.strip_prefix("---") else {
        return (metadata, content.trim().to_string());
    };
    let Some((frontmatter, instructions)) = rest.split_once("\n---") else {
        return (metadata, content.trim().to_string());
    };
    for line in frontmatter.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(value)
            .unwrap_or_else(|_| Value::String(unquote_frontmatter(value)));
        metadata.insert(key.to_string(), parsed);
    }
    (metadata, instructions.trim().to_string())
}

fn subdirectory_paths(paths: &[String], directory: &str) -> Vec<String> {
    let prefix = format!("{directory}/");
    paths
        .iter()
        .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
        .collect()
}

async fn publish_skill(pool: &PgPool, id: &str, request: Request, headers: &HeaderMap) -> Response {
    let input = match body(request).await {
        Ok(v) if v.is_object() => v,
        Ok(_) => return body_error(headers, false),
        Err(m) => return body_error(headers, m),
    };
    let Some(skill_path) = input.get("skillPath").and_then(Value::as_str) else {
        return body_error(headers, false);
    };
    let Some(current) = (match resolved_skill(pool, id).await {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }) else {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    };
    let cwd = match std::env::current_dir() {
        Ok(path) => path,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let base = match std::env::var_os("SKILLS_BASE_DIR") {
        Some(path) => PathBuf::from(path),
        None => cwd.clone(),
    };
    let allowed_base = normalize_absolute(&base, &cwd);
    let path = normalize_absolute(Path::new(skill_path), &cwd);
    if path != allowed_base && !path.starts_with(&allowed_base) {
        return err(
            StatusCode::BAD_REQUEST,
            format!(
                "skillPath must be within the allowed directory: {}",
                allowed_base.display()
            ),
            headers,
        );
    }
    let metadata = match fs::metadata(&path) {
        Ok(v) => v,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return err(
                StatusCode::BAD_REQUEST,
                format!(
                    "skillPath does not exist on the server filesystem: {}. Create the skill directory (with a SKILL.md) before publishing, or use a skill that was materialized to disk.",
                    path.display()
                ),
                headers,
            );
        }
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !metadata.is_dir() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("skillPath is not a directory: {}", path.display()),
            headers,
        );
    }
    if fs::metadata(path.join("SKILL.md")).is_err() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("skillPath is missing SKILL.md: {}", path.display()),
            headers,
        );
    }
    let file_root = path.clone();
    let raw_files = match tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        collect_skill_files(&file_root, &file_root, &mut files).map(|()| files)
    })
    .await
    {
        Ok(Ok(files)) => files,
        _ => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let mut tree_entries = serde_json::Map::new();
    let mut blobs = BTreeMap::<String, (String, usize, Option<&'static str>)>::new();
    let mut file_nodes = Vec::new();
    let mut paths = Vec::new();
    let mut skill_md = None;
    for (relative, raw) in raw_files {
        let mime = skill_mime(&relative);
        let binary = mime.is_some_and(|mime| {
            !mime.starts_with("text/") && mime != "application/json" && mime != "image/svg+xml"
        });
        let content = if binary {
            BASE64.encode(&raw)
        } else {
            String::from_utf8_lossy(&raw).into_owned()
        };
        if relative == "SKILL.md" {
            skill_md = Some(content.clone());
        }
        let hashed = if binary {
            raw
        } else {
            content.as_bytes().to_vec()
        };
        let size = hashed.len();
        let hash = Sha256::digest(&hashed)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mut entry = json!({"blobHash":hash,"size":size});
        if let Some(mime) = mime {
            entry["mimeType"] = json!(mime);
        }
        if binary {
            entry["encoding"] = json!("base64");
        }
        tree_entries.insert(relative.clone(), entry);
        blobs.entry(hash).or_insert((content.clone(), size, mime));
        paths.push(relative.clone());
        let segments = relative
            .split('/')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        add_skill_file_node(&mut file_nodes, &segments, &content);
    }
    sort_skill_file_nodes(&mut file_nodes);
    let Some(skill_md) = skill_md else {
        return err(
            StatusCode::BAD_REQUEST,
            format!("skillPath is missing SKILL.md: {}", path.display()),
            headers,
        );
    };
    let (frontmatter, instructions) = parse_skill_frontmatter(&skill_md);
    let mut snapshot = serde_json::Map::new();
    for key in [
        "name",
        "description",
        "license",
        "compatibility",
        "metadata",
    ] {
        if let Some(value) = frontmatter.get(key) {
            snapshot.insert(key.to_string(), value.clone());
        }
    }
    snapshot.insert("instructions".to_string(), json!(instructions));
    for (dir, key) in [
        ("references", "references"),
        ("scripts", "scripts"),
        ("assets", "assets"),
    ] {
        let values = subdirectory_paths(&paths, dir);
        if !values.is_empty() {
            snapshot.insert(key.to_string(), json!(values));
        }
    }
    let tree = json!({"entries":tree_entries});
    let mut config = obj();
    for key in [
        "name",
        "description",
        "instructions",
        "license",
        "compatibility",
        "source",
        "references",
        "scripts",
        "assets",
        "files",
        "metadata",
        "tree",
    ] {
        if let Some(value) = current.get(key) {
            config[key] = value.clone();
        }
    }
    for (key, value) in snapshot {
        config[key] = value;
    }
    config["tree"] = tree;
    config["files"] = json!(file_nodes);
    for (hash, (content, size, mime)) in blobs {
        if sqlx::query("INSERT INTO mastra_skill_blobs(hash,content,size,\"mimeType\",\"createdAt\") VALUES($1,$2,$3,$4,now()) ON CONFLICT(hash) DO NOTHING").bind(hash).bind(content).bind(size as i64).bind(mime).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    }
    let field_order = [
        "name",
        "description",
        "instructions",
        "license",
        "compatibility",
        "source",
        "references",
        "scripts",
        "assets",
        "files",
        "metadata",
        "tree",
    ];
    let changed = field_order
        .iter()
        .filter(|field| config.get(**field) != current.get(**field))
        .copied()
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        let msg = format!("Updated {}", changed.join(", "));
        if create_skill_version(pool, id, &config, json!(changed), Some(&msg))
            .await
            .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let latest=match sqlx::query_scalar::<_,String>("SELECT id FROM mastra_skill_versions WHERE \"skillId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1").bind(id).fetch_optional(pool).await{Ok(v)=>v,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)};
    if sqlx::query("UPDATE mastra_skills SET status='published',\"activeVersionId\"=COALESCE($2,\"activeVersionId\"),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(latest).execute(pool).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    match resolved_skill(pool, id).await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        Ok(None) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to resolve skill after publish",
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

// Source branches: stored-skills.js:51-151,153-185,187-238,358-429; stored-skill-favorites.js:39-101; workspace-DFqhWFet.js:11141-11387; workspace-skills-38OY32_b.js:1737-1750.
async fn skills(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/skills").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_skill(pool, request.uri(), headers).await,
            Method::POST => create_skill(pool, request, headers).await,
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let parts = tail.trim_start_matches('/').split('/').collect::<Vec<_>>();
    let id = parts[0];
    if parts.len() == 2 && parts[1] == "publish" && method == Method::POST {
        return publish_skill(pool, id, request, headers).await;
    }
    if parts.len() == 2
        && parts[1] == "favorite"
        && (method == Method::PUT || method == Method::DELETE)
    {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    if parts.len() != 1 || id.is_empty() {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => match resolved_skill(pool, id).await {
            Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        },
        Method::PATCH => update_skill(pool, id, request, headers).await,
        Method::DELETE => delete_skill(pool, id, headers).await,
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
    }
}

// Source branches: dynamic-workflows-DF9X_oDG.js:213-242, 246-270, 280-314, 321-348.
async fn workflows(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/workflows").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => {
                let status = query(request.uri(), "status").unwrap_or_else(|| "active".to_owned());
                let author_id = query(request.uri(), "authorId");
                let rows = match sqlx::query("SELECT to_jsonb(w) AS record FROM mastra_workflow_definitions w WHERE w.status=$1 AND ($2::text IS NULL OR w.\"authorId\"=$2) ORDER BY w.\"updatedAt\" DESC")
                    .bind(&status).bind(author_id.as_deref()).fetch_all(pool).await {
                    Ok(rows) => rows,
                    Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", headers),
                };
                let workflows = rows
                    .into_iter()
                    .map(|row| {
                        let mut record = value(&row, "record");
                        strip(&mut record, &["createdAtZ", "updatedAtZ"]);
                        strip_nulls(
                            &mut record,
                            &[
                                "authorId",
                                "metadata",
                                "requestContextSchema",
                                "schedule",
                                "stateSchema",
                            ],
                        );
                        record
                    })
                    .collect::<Vec<_>>();
                let total = workflows.len();
                native_json(
                    StatusCode::OK,
                    json!({"workflows":workflows,"total":total}),
                    headers,
                )
            }
            Method::POST => {
                let config = match body(request).await {
                    Ok(value) if value.is_object() => value,
                    Ok(_) => return body_error(headers, false),
                    Err(malformed) => return body_error(headers, malformed),
                };
                let Some(id) = config.get("id").and_then(Value::as_str) else {
                    return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
                };
                for field in ["inputSchema", "outputSchema"] {
                    if !config.get(field).is_some_and(Value::is_object) {
                        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
                    }
                }
                if !config.get("graph").is_some_and(Value::is_array) {
                    return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
                }
                let dependencies = config.get("dependencies").and_then(Value::as_array);
                let mut definitions = dependencies.cloned().unwrap_or_default();
                definitions.push(config.clone());
                let invalid_graph_id = definitions.iter().find_map(|definition| {
                    definition
                        .get("graph")
                        .and_then(Value::as_array)
                        .filter(|graph| graph.is_empty())
                        .and_then(|_| definition.get("id").and_then(Value::as_str))
                });
                if let Some(invalid_graph_id) = invalid_graph_id {
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!(
                            "Dynamic workflow \"{invalid_graph_id}\" failed validation with 1 issue(s):\n- [empty-graph] graph: Workflow graph must contain at least one step."
                        ),
                        headers,
                    );
                }
                for definition in &definitions {
                    let Some(definition_id) = definition.get("id").and_then(Value::as_str) else {
                        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
                    };
                    let sql = "INSERT INTO mastra_workflow_definitions (id,description,metadata,\"inputSchema\",\"outputSchema\",\"stateSchema\",\"requestContextSchema\",graph,status,source,\"createdAt\",\"updatedAt\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'active','storage',now(),now()) ON CONFLICT (id) DO UPDATE SET description=EXCLUDED.description,metadata=EXCLUDED.metadata,\"inputSchema\"=EXCLUDED.\"inputSchema\",\"outputSchema\"=EXCLUDED.\"outputSchema\",\"stateSchema\"=EXCLUDED.\"stateSchema\",\"requestContextSchema\"=EXCLUDED.\"requestContextSchema\",graph=EXCLUDED.graph,\"updatedAt\"=now()";
                    if sqlx::query(sql)
                        .bind(definition_id)
                        .bind(definition.get("description").and_then(Value::as_str))
                        .bind(definition.get("metadata"))
                        .bind(definition.get("inputSchema"))
                        .bind(definition.get("outputSchema"))
                        .bind(definition.get("stateSchema"))
                        .bind(definition.get("requestContextSchema"))
                        .bind(definition.get("graph"))
                        .execute(pool)
                        .await
                        .is_err()
                    {
                        return err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Internal Server Error",
                            headers,
                        );
                    }
                }
                let mut response = json!({"ok":true,"id":id});
                if let Some(dependencies) = dependencies.filter(|values| !values.is_empty()) {
                    response["dependencyIds"] = json!(
                        dependencies
                            .iter()
                            .filter_map(|definition| definition.get("id").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                    );
                }
                native_json(StatusCode::OK, response, headers)
            }
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let id = tail.trim_start_matches('/');
    if id.is_empty() || id.contains('/') {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => match get_record(
            pool,
            "SELECT to_jsonb(w) AS record FROM mastra_workflow_definitions w WHERE w.id=$1",
            id,
        )
        .await
        {
            Ok(Some(mut value)) => {
                strip(&mut value, &["createdAtZ", "updatedAtZ"]);
                strip_nulls(
                    &mut value,
                    &[
                        "authorId",
                        "metadata",
                        "requestContextSchema",
                        "schedule",
                        "stateSchema",
                    ],
                );
                native_json(StatusCode::OK, value, headers)
            }
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Dynamic workflow \"{id}\" not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        },
        Method::DELETE => {
            if sqlx::query("DELETE FROM mastra_workflow_definitions WHERE id=$1")
                .bind(id)
                .execute(pool)
                .await
                .is_err()
            {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
            native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Workflow {id} deleted")}),
                headers,
            )
        }
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
    }
}

pub(super) async fn handle(
    State(original_state): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(readiness): Extension<std::sync::Arc<Readiness>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let prefix = [
        "/api/stored/mcp-clients",
        "/api/stored/skills",
        "/api/stored/workflows",
        "/api/stored/workspaces",
    ];
    if !prefix
        .iter()
        .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
    {
        return original::proxy(State(original_state), request).await;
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
    if ensure_tables(&storage.pool, &readiness).await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            &headers,
        );
    }
    if path.starts_with("/api/stored/mcp-clients") {
        mcp(&storage.pool, request, &headers).await
    } else if path.starts_with("/api/stored/skills") {
        skills(&storage.pool, request, &headers).await
    } else if path.starts_with("/api/stored/workflows") {
        workflows(&storage.pool, request, &headers).await
    } else {
        workspaces(&storage.pool, request, &headers).await
    }
}
