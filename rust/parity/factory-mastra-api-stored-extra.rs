use axum::{
    extract::{Extension, Request},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::factory_mastra_api_stored_agents::{invalid_body, read_body};
use super::{ProjectReads, local_mutation_request, native_json};

pub(super) const CREATE_FAVORITES: &str = "CREATE TABLE IF NOT EXISTS mastra_favorites (\"userId\" TEXT NOT NULL,\"entityType\" TEXT NOT NULL,\"entityId\" TEXT NOT NULL,\"createdAt\" TIMESTAMP NOT NULL,PRIMARY KEY (\"userId\",\"entityType\",\"entityId\"))";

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
                CREATE_FAVORITES,
                "CREATE TABLE IF NOT EXISTS mastra_skill_blobs (hash TEXT PRIMARY KEY NOT NULL,content TEXT NOT NULL,size INTEGER NOT NULL,\"mimeType\" TEXT,\"createdAt\" TIMESTAMP NOT NULL)",
            ] {
                sqlx::query(ddl).execute(pool).await?;
            }
            Ok(())
        })
        .await
        .map(|_| ())
}

pub(super) async fn toggle_favorite(
    pool: &PgPool,
    user_id: &str,
    entity_type: &str,
    entity_id: &str,
    favorited: bool,
) -> Result<Value, sqlx::Error> {
    let entity_table = match entity_type {
        "agent" => "mastra_agents",
        "skill" => "mastra_skills",
        _ => {
            return Err(sqlx::Error::Protocol(
                "unsupported favorite entity type".to_owned(),
            ));
        }
    };
    let mut transaction = pool.begin().await?;
    let exists = sqlx::query(&format!("SELECT id FROM {entity_table} WHERE id=$1 AND (\"authorId\"=$2 OR \"authorId\" IS NULL OR visibility='public') FOR UPDATE"))
        .bind(entity_id).bind(user_id)
        .fetch_optional(&mut *transaction)
        .await?;
    if exists.is_none() {
        return Err(sqlx::Error::RowNotFound);
    }
    let changed = if favorited {
        sqlx::query("INSERT INTO mastra_favorites (\"userId\",\"entityType\",\"entityId\",\"createdAt\") VALUES ($1,$2,$3,now()) ON CONFLICT (\"userId\",\"entityType\",\"entityId\") DO NOTHING")
            .bind(user_id)
            .bind(entity_type)
            .bind(entity_id)
            .execute(&mut *transaction)
            .await?
            .rows_affected() > 0
    } else {
        sqlx::query("DELETE FROM mastra_favorites WHERE \"userId\"=$1 AND \"entityType\"=$2 AND \"entityId\"=$3")
            .bind(user_id)
            .bind(entity_type)
            .bind(entity_id)
            .execute(&mut *transaction)
            .await?
            .rows_affected() > 0
    };
    let count = sqlx::query_scalar::<_, i32>("SELECT COUNT(*)::integer FROM mastra_favorites WHERE \"entityType\"=$1 AND \"entityId\"=$2")
        .bind(entity_type)
        .bind(entity_id)
        .fetch_one(&mut *transaction)
        .await?;
    sqlx::query(&format!("UPDATE {entity_table} SET \"favoriteCount\"=$2,\"updatedAt\"=CASE WHEN $3 THEN now() ELSE \"updatedAt\" END WHERE id=$1"))
        .bind(entity_id)
        .bind(count)
        .bind(changed)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(json!({"favorited":favorited,"favoriteCount":count}))
}

fn err(status: StatusCode, message: impl Into<String>, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message.into()}), headers)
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

#[path = "factory-stored-mcp.rs"]
mod clients;
#[path = "factory-stored-skills.rs"]
mod skill_store;
#[path = "factory-stored-workspaces.rs"]
mod spaces;

async fn workflows(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/workflows").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => {
                let status = query(request.uri(), "status").unwrap_or_else(|| "active".to_owned());
                let author_id = query(request.uri(), "authorId");
                let author_filter_present = author_id.is_some();
                let rows = match sqlx::query("SELECT to_jsonb(w) AS record FROM mastra_workflow_definitions w WHERE w.status=$1 AND (NOT $2::boolean OR w.\"authorId\"=$3) ORDER BY w.\"updatedAt\" DESC")
                    .bind(&status).bind(author_filter_present).bind(author_id.as_deref()).fetch_all(pool).await {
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
                let config = match read_body(request, headers).await {
                    Ok(value) if value.is_object() => value,
                    Ok(_) => return invalid_body(headers),
                    Err(response) => return response,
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
    if ensure_tables(&storage.pool, &readiness).await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            &headers,
        );
    }
    if path.starts_with("/api/stored/mcp-clients") {
        clients::mcp(&storage.pool, request, &headers).await
    } else if path.starts_with("/api/stored/skills") {
        skill_store::skills(&storage.pool, request, &headers).await
    } else if path.starts_with("/api/stored/workflows") {
        workflows(&storage.pool, request, &headers).await
    } else {
        spaces::workspaces(&storage.pool, request, &headers).await
    }
}
