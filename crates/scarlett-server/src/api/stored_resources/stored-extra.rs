use axum::{
    extract::{Extension, Request},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::stored_agents::{invalid_body, read_body};
use super::contract::agent_api::stored_scope::{StoredAction, StoredResource, StoredScope};
use super::{ProjectReads, local_mutation_request, native_json};

pub(super) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    for ddl in [
        "CREATE TABLE IF NOT EXISTS scarlett_mcp_clients (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_mcp_client_versions (id TEXT PRIMARY KEY NOT NULL,\"mcpClientId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,servers JSONB NOT NULL,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_workspaces (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_workspace_versions (id TEXT PRIMARY KEY NOT NULL,\"workspaceId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,filesystem JSONB,sandbox JSONB,mounts JSONB,search JSONB,skills JSONB,tools JSONB,\"autoSync\" BOOLEAN,\"operationTimeout\" NUMERIC,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_skills (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,visibility TEXT,\"favoriteCount\" INTEGER DEFAULT 0,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_skill_versions (id TEXT PRIMARY KEY NOT NULL,\"skillId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT NOT NULL,instructions TEXT NOT NULL,license TEXT,compatibility JSONB,source JSONB,\"references\" JSONB,scripts JSONB,assets JSONB,files JSONB,metadata JSONB,tree JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())",
        "CREATE TABLE IF NOT EXISTS scarlett_workflow_definitions (id TEXT NOT NULL,description TEXT,metadata JSONB,\"inputSchema\" JSONB NOT NULL,\"outputSchema\" JSONB NOT NULL,\"stateSchema\" JSONB,\"requestContextSchema\" JSONB,graph JSONB NOT NULL,schedule JSONB,status TEXT NOT NULL,source TEXT NOT NULL,\"authorId\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW(),org_id TEXT,project_id UUID)",
        "CREATE TABLE IF NOT EXISTS scarlett_skill_blobs (hash TEXT PRIMARY KEY NOT NULL,content TEXT NOT NULL,size INTEGER NOT NULL,\"mimeType\" TEXT,\"createdAt\" TIMESTAMP NOT NULL)",
    ] {
        sqlx::query(ddl).execute(pool).await?;
    }
    sqlx::raw_sql(include_str!(
        "../../../../../migrations/0474-stored-workflow-scope.sql"
    ))
    .execute(pool)
    .await?;
    super::stored_agents::scope_schema(pool).await
}

pub(super) async fn toggle_favorite(
    pool: &PgPool,
    scope: &StoredScope,
    resource: StoredResource,
    entity_id: &str,
    favorited: bool,
) -> Result<Value, sqlx::Error> {
    let (entity_type, table) = match resource {
        StoredResource::Agents => ("agent", "scarlett_agents"),
        StoredResource::Skills => ("skill", "scarlett_skills"),
        StoredResource::Workspaces
        | StoredResource::McpClients
        | StoredResource::PromptBlocks
        | StoredResource::Scorers => {
            return Err(sqlx::Error::Protocol(
                "unsupported favorite entity type".to_owned(),
            ));
        }
    };
    let mut transaction = pool.begin().await?;
    let (owner, public) = sqlx::query_as::<_, (Option<String>, bool)>(&format!(
        r#"SELECT "authorId",(visibility='public' AND ($4 OR status='published')) IS TRUE
           FROM {table} WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid FOR UPDATE"#
    ))
    .bind(entity_id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(resource != StoredResource::Agents)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;
    if !scope.allows(StoredAction::Read, owner.as_deref(), public) {
        return Err(sqlx::Error::RowNotFound);
    }
    let statement = if favorited {
        r#"INSERT INTO scarlett_favorites ("userId","entityType","entityId","createdAt",org_id,project_id)
           VALUES ($1,$2,$3,now(),$4,$5::uuid) ON CONFLICT DO NOTHING"#
    } else {
        r#"DELETE FROM scarlett_favorites WHERE "userId"=$1 AND "entityType"=$2 AND "entityId"=$3
           AND org_id=$4 AND project_id=$5::uuid"#
    };
    let changed = sqlx::query(statement)
        .bind(scope.user_id())
        .bind(entity_type)
        .bind(entity_id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .execute(&mut *transaction)
        .await?
        .rows_affected()
        > 0;
    let count: i32 = sqlx::query_scalar(&format!(
        r#"UPDATE {table} SET "updatedAt"=CASE WHEN $5 THEN now() ELSE "updatedAt" END,
           "favoriteCount"=(SELECT COUNT(*)::integer FROM scarlett_favorites WHERE "entityType"=$4
               AND "entityId"=$1 AND org_id=$2 AND project_id=$3::uuid)
           WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid RETURNING "favoriteCount""#
    ))
    .bind(entity_id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(entity_type)
    .bind(changed)
    .fetch_one(&mut *transaction)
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

pub(super) fn normalize_date_time(value: &mut Value, field: &str, zoned_field: &str) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if let Some(timestamp @ Value::String(_)) = object.remove(zoned_field) {
        object.insert(field.to_owned(), timestamp);
    } else if let Some(Value::String(timestamp)) = object.get_mut(field)
        && timestamp
            .split_once('T')
            .is_some_and(|(_, time)| !time.contains(['Z', '+', '-']))
    {
        timestamp.push('Z');
    }
}

pub(super) fn parse_page_fields(
    page: Option<&str>,
    per_page: Option<&str>,
    default_per_page: usize,
) -> Result<(usize, usize), ()> {
    let parse = |value: Option<&str>| -> Result<Option<usize>, ()> {
        value
            .map(|value| {
                let parsed = value.parse::<u64>().map_err(|_| ())?;
                if parsed > 9_007_199_254_740_991 {
                    return Err(());
                }
                usize::try_from(parsed).map_err(|_| ())
            })
            .transpose()
    };
    let page = parse(page)?.unwrap_or(0);
    let per_page = parse(per_page)?.unwrap_or(default_per_page);
    if per_page == 0 || page.checked_mul(per_page).is_none() {
        return Err(());
    }
    Ok((page, per_page))
}

pub(super) fn parse_page_params(
    query: Option<&str>,
    default_per_page: usize,
) -> Result<(usize, usize), ()> {
    let mut page = None;
    let mut per_page = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let slot = match key.as_ref() {
            "page" => &mut page,
            "perPage" => &mut per_page,
            _ => continue,
        };
        if slot.is_some() {
            return Err(());
        }
        *slot = Some(value.into_owned());
    }
    parse_page_fields(page.as_deref(), per_page.as_deref(), default_per_page)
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

fn value(row: &sqlx::postgres::PgRow, column: &str) -> Result<Value, sqlx::Error> {
    Ok(match row.try_get::<Option<Value>, _>(column)? {
        Some(value) => value,
        None => Value::Null,
    })
}

pub(super) fn strip(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for field in fields {
            object.remove(*field);
        }
    }
}

pub(super) fn strip_nulls(value: &mut Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        for field in fields {
            if object.get(*field).is_some_and(Value::is_null) {
                object.remove(*field);
            }
        }
    }
}

pub(super) fn strip_nulls_except(value: &mut Value, fields: &[&str], preserved: Option<&str>) {
    if let Some(object) = value.as_object_mut() {
        for field in fields {
            if Some(*field) != preserved && object.get(*field).is_some_and(Value::is_null) {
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

async fn get_scoped_record(
    pool: &PgPool,
    sql: &str,
    id: &str,
    scope: &StoredScope,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query(sql)
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(pool)
        .await?
        .map(|row| value(&row, "record"))
        .transpose()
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
        .await?
        .map(|row| value(&row, "record"))
        .transpose()
}

pub(super) fn response_version_fields(
    mut version: Value,
    optional: &[&str],
    preserved: Option<&str>,
) -> Value {
    strip(&mut version, &["createdAtZ"]);
    strip_nulls_except(&mut version, optional, preserved);
    version
}

fn response_version(version: Value, optional: &[&str]) -> Value {
    response_version_fields(version, optional, None)
}

#[path = "stored-skills.rs"]
mod skill_store;
pub(super) use skill_store::{import_registry_skill, import_skills_sh};
#[path = "stored-workspaces.rs"]
mod spaces;

#[path = "stored-workflow-write.rs"]
mod workflow_write;
pub(super) use workflow_write::{save_workflow_definition, save_workflow_definition_if_unchanged};

pub(super) async fn delete_workflow_definition(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "DELETE FROM scarlett_workflow_definitions WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid",
    )
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn workflows(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/workflows").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => {
                let status = query(request.uri(), "status").unwrap_or_else(|| "active".to_owned());
                let author_id = query(request.uri(), "authorId");
                let author_filter_present = author_id.is_some();
                let rows = match sqlx::query("SELECT to_jsonb(w) AS record FROM scarlett_workflow_definitions w WHERE w.status=$1 AND w.org_id=$4 AND w.project_id=$5::uuid AND (NOT $2::boolean OR w.\"authorId\"=$3) ORDER BY w.\"updatedAt\" DESC")
                    .bind(&status).bind(author_filter_present).bind(author_id.as_deref()).bind(scope.org_id()).bind(scope.project_key()).fetch_all(pool).await {
                    Ok(rows) => rows,
                    Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", headers),
                };
                let workflows = rows
                    .into_iter()
                    .map(|row| {
                        let mut record = value(&row, "record")?;
                        strip(
                            &mut record,
                            &["createdAtZ", "updatedAtZ", "org_id", "project_id"],
                        );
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
                        Ok(record)
                    })
                    .collect::<Result<Vec<_>, sqlx::Error>>();
                let workflows = match workflows {
                    Ok(workflows) => workflows,
                    Err(error) => return super::stored_agents::storage_failure(&error, headers),
                };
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
                let (status, body) = save_workflow_definition(pool, scope, &config).await;
                native_json(status, body, headers)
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
        Method::GET => match get_scoped_record(
            pool,
            "SELECT to_jsonb(w) AS record FROM scarlett_workflow_definitions w WHERE w.id=$1 AND w.org_id=$2 AND w.project_id=$3::uuid",
            id,
            scope,
        )
        .await
        {
            Ok(Some(mut value)) => {
                strip(&mut value, &["createdAtZ", "updatedAtZ", "org_id", "project_id"]);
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
            let deleted = match delete_workflow_definition(pool, scope, id).await {
                Ok(deleted) => deleted,
                Err(_) => {
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            };
            if !deleted {
                return err(
                    StatusCode::NOT_FOUND,
                    format!("Dynamic workflow \"{id}\" not found"),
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
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let prefix = [
        "/api/stored/skills",
        "/api/stored/workflows",
        "/api/stored/workspaces",
    ];
    if !prefix
        .iter()
        .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
    {
        return super::route_registry_api::not_found(request.headers());
    }
    let headers = request.headers().clone();
    if request.method() == Method::OPTIONS {
        return super::health::options(&headers);
    }
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    if path.starts_with("/api/stored/skills") {
        skill_store::skills(&storage.pool, request, &headers).await
    } else if path.starts_with("/api/stored/workflows") {
        let scope = match StoredScope::resolve_for(&request, &storage.pool).await {
            Ok(scope) => scope,
            Err(response) => return response,
        };
        workflows(&storage.pool, &scope, request, &headers).await
    } else {
        spaces::workspaces(&storage.pool, request, &headers).await
    }
}
