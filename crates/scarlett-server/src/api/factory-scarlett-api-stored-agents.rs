use axum::{
    body::to_bytes,
    extract::{Extension, Request},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{Executor, PgPool, Postgres, Row};

use super::factory_request_auth::LOCAL_USER_ID;
use super::{ProjectReads, local_mutation_request, native_json};

pub(super) use scarlett_core::domain::stored_agent_schema::{
    received, received_or_undefined, rule_group_valid, snapshot_config_issues,
};

#[path = "factory-scarlett-api-stored-agents-editor.rs"]
pub(super) mod editor;
#[path = "factory-agent-instruction-preview.rs"]
mod preview;

#[path = "factory-agent-clone.rs"]
mod agent_clone;
#[cfg(test)]
#[path = "factory-scarlett-api-stored-agents-listing-tests.rs"]
mod listing_tests;
#[path = "factory-agent-model-selection.rs"]
pub(super) mod models;
#[cfg(test)]
#[path = "factory-scarlett-api-stored-agents-mutation-tests.rs"]
mod mutation_tests;
#[path = "factory-scarlett-api-stored-agents-mutations.rs"]
mod mutations;
#[path = "factory-scarlett-api-stored-agents-provider-validation.rs"]
pub(crate) mod provider_validation;
pub(super) use agent_clone::handle as clone_agent;
pub(crate) use provider_validation::model_provider_issues;
#[path = "factory-scarlett-api-stored-tool-policy.rs"]
pub(super) mod tool_policy;

const BODY_LIMIT: usize = 1_048_576;
const STORED_AGENT_PAGE_SIZE: i64 = 100;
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
const CREATE_FAVORITES: &str = "CREATE TABLE IF NOT EXISTS scarlett_favorites (\"userId\" TEXT NOT NULL,\"entityType\" TEXT NOT NULL,\"entityId\" TEXT NOT NULL,\"createdAt\" TIMESTAMP WITHOUT TIME ZONE NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT now(),PRIMARY KEY (\"userId\",\"entityType\",\"entityId\"))";
const CREATE_AGENTS: &str = "CREATE TABLE IF NOT EXISTS scarlett_agents (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,visibility TEXT,metadata JSONB,\"favoriteCount\" INTEGER DEFAULT 0,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const CREATE_AGENT_VERSIONS: &str = "CREATE TABLE IF NOT EXISTS scarlett_agent_versions (id TEXT PRIMARY KEY NOT NULL,\"agentId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,instructions TEXT NOT NULL,model JSONB NOT NULL,\"modelList\" JSONB,tools JSONB,\"defaultOptions\" JSONB,workflows JSONB,agents JSONB,\"integrationTools\" JSONB,\"toolProviders\" JSONB,\"inputProcessors\" JSONB,\"outputProcessors\" JSONB,memory JSONB,scorers JSONB,\"mcpClients\" JSONB,\"requestContextSchema\" JSONB,workspace JSONB,skills JSONB,\"skillsFormat\" TEXT,durable JSONB,browser JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())";

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(CREATE_AGENTS).execute(pool).await?;
    sqlx::query(CREATE_AGENT_VERSIONS).execute(pool).await?;
    sqlx::query(CREATE_FAVORITES).execute(pool).await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_favorites_entity ON scarlett_favorites (\"entityType\", \"entityId\")").execute(pool).await?;
    Ok(())
}

fn response(
    status: StatusCode,
    message: impl Into<String>,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(status, json!({"error": message.into()}), headers)
}
pub(super) fn invalid_body(headers: &axum::http::HeaderMap) -> Response {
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
pub(super) async fn read_body(
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Result<Value, Response> {
    let bytes = to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| invalid_body(headers))?;
    if bytes.is_empty() {
        return Err(invalid_body(headers));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        super::factory_scarlett_api_agents::malformed_json(&bytes, &error, headers)
    })
}

fn empty_model(value: &Value) -> bool {
    value.as_object().is_some_and(serde_json::Map::is_empty)
}

fn merged(parent: &mut Value, version: Option<&Value>) {
    let Some(record) = parent.as_object_mut() else {
        return;
    };
    if let Some(config) = version.and_then(Value::as_object) {
        VERSION_CONFIG
            .iter()
            .filter_map(|field| {
                config
                    .get(*field)
                    .filter(|value| {
                        (!value.is_null() && (*field != "model" || !empty_model(value)))
                            || *field == "description"
                            || *field == "skillsFormat"
                    })
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .for_each(|(field, value)| {
                record.insert(field, value);
            });
    }
    if let Some(version_id) = version.and_then(|version| version.get("id")).cloned() {
        record.insert("resolvedVersionId".to_owned(), version_id);
    }
    if record.get("favoriteCount").is_some_and(Value::is_null) {
        record.remove("favoriteCount");
    }
    record.remove("createdAtZ");
    record.remove("updatedAtZ");
    if record.get("metadata").is_some_and(Value::is_null) {
        record.remove("metadata");
    }
}

pub(super) async fn get_resolved(
    pool: &PgPool,
    id: &str,
    status: &str,
) -> Result<Option<Value>, sqlx::Error> {
    resolve(pool, id, status, None).await
}

pub(super) async fn resolve<'e>(
    db: impl Executor<'e, Database = Postgres>,
    id: &str,
    status: &str,
    version_id: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(r#"SELECT to_jsonb(a) AS parent, to_jsonb(v) AS version
        FROM scarlett_agents a LEFT JOIN scarlett_agent_versions v ON v."agentId"=a.id
        AND v.id = COALESCE($3::text, CASE WHEN $2 = 'draft' THEN
            (SELECT id FROM scarlett_agent_versions WHERE "agentId"=a.id ORDER BY "versionNumber" DESC LIMIT 1)
            ELSE a."activeVersionId" END)
        WHERE a.id=$1 AND ($3::text IS NULL OR v.id IS NOT NULL)"#)
        .bind(id).bind(status).bind(version_id).fetch_optional(db).await?;
    Ok(row.map(|row| {
        let mut parent: Value = row.get("parent");
        let version: Option<Value> = row.get("version");
        merged(&mut parent, version.as_ref());
        parent
    }))
}

fn owned(agent: &Value) -> bool {
    agent.get("authorId").and_then(Value::as_str) == Some(LOCAL_USER_ID)
}

fn readable(agent: &Value, status: &str) -> bool {
    owned(agent)
        || (status == "published"
            && agent["status"] == "published"
            && agent["visibility"] == "public")
}

#[derive(Clone, Copy)]
enum VersionOrderField {
    VersionNumber,
    CreatedAt,
}

#[derive(Clone, Copy)]
enum VersionOrderDirection {
    Asc,
    Desc,
}

fn parse_version_page(query: Option<&str>) -> Result<(usize, usize), ()> {
    parse_page(query, 20)
}

fn parse_page(query: Option<&str>, default_per_page: usize) -> Result<(usize, usize), ()> {
    let (page, per_page) =
        super::factory_scarlett_api_stored_extra::parse_page_params(query, default_per_page)?;
    let offset = page.checked_mul(per_page).ok_or(())?;
    i64::try_from(offset).map_err(|_| ())?;
    i64::try_from(per_page).map_err(|_| ())?;
    Ok((page, per_page))
}

fn parse_version_order(
    query: Option<&str>,
) -> Result<(VersionOrderField, VersionOrderDirection), ()> {
    let mut field = None;
    let mut direction = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let slot = match key.as_ref() {
            "field" | "orderBy[field]" | "orderBy.field" => &mut field,
            "direction" | "orderBy[direction]" | "orderBy.direction" => &mut direction,
            _ => continue,
        };
        if slot.is_some() {
            return Err(());
        }
        *slot = Some(value.into_owned());
    }
    let field = match field.as_deref().unwrap_or("versionNumber") {
        "versionNumber" => VersionOrderField::VersionNumber,
        "createdAt" => VersionOrderField::CreatedAt,
        _ => return Err(()),
    };
    let direction = match direction.as_deref().unwrap_or("DESC") {
        "ASC" => VersionOrderDirection::Asc,
        "DESC" => VersionOrderDirection::Desc,
        _ => return Err(()),
    };
    Ok((field, direction))
}

async fn get_versions(
    pool: &PgPool,
    id: &str,
    order_field: VersionOrderField,
    direction: VersionOrderDirection,
    page: usize,
    per_page: usize,
) -> Result<(Vec<Value>, i64), sqlx::Error> {
    let order_column = match order_field {
        VersionOrderField::VersionNumber => "v.\"versionNumber\"",
        VersionOrderField::CreatedAt => "v.\"createdAt\"",
    };
    let order_direction = match direction {
        VersionOrderDirection::Asc => "ASC",
        VersionOrderDirection::Desc => "DESC",
    };
    let limit = i64::try_from(per_page).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let offset = i64::try_from(
        page.checked_mul(per_page)
            .ok_or_else(|| sqlx::Error::Protocol("version page offset overflow".to_owned()))?,
    )
    .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let total = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_agent_versions v JOIN scarlett_agents a ON a.id=v.\"agentId\" WHERE a.id=$1 AND a.\"authorId\"=$2",
    )
    .bind(id)
    .bind(LOCAL_USER_ID)
    .fetch_one(pool)
    .await?;
    let query = format!(
        "SELECT to_jsonb(v) AS version FROM scarlett_agent_versions v JOIN scarlett_agents a ON a.id=v.\"agentId\" WHERE a.id=$1 AND a.\"authorId\"=$2 ORDER BY {order_column} {order_direction},v.\"versionNumber\" ASC,v.id ASC LIMIT $3 OFFSET $4"
    );
    let rows = sqlx::query(&query)
        .bind(id)
        .bind(LOCAL_USER_ID)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;
    let versions = rows
        .into_iter()
        .map(|row| row.try_get::<Value, _>("version").map(parsed_version))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((versions, total))
}
async fn get_all_versions(
    pool: &PgPool,
    id: &str,
    order_field: VersionOrderField,
    direction: VersionOrderDirection,
) -> Result<Vec<Value>, sqlx::Error> {
    let order_column = match order_field {
        VersionOrderField::VersionNumber => "v.\"versionNumber\"",
        VersionOrderField::CreatedAt => "v.\"createdAt\"",
    };
    let order_direction = match direction {
        VersionOrderDirection::Asc => "ASC",
        VersionOrderDirection::Desc => "DESC",
    };
    let query = format!(
        "SELECT to_jsonb(v) AS version FROM scarlett_agent_versions v JOIN scarlett_agents a ON a.id=v.\"agentId\" WHERE a.id=$1 AND a.\"authorId\"=$2 ORDER BY {order_column} {order_direction},v.\"versionNumber\" ASC,v.id ASC"
    );
    sqlx::query(&query)
        .bind(id)
        .bind(LOCAL_USER_ID)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| row.try_get::<Value, _>("version").map(parsed_version))
        .collect()
}
async fn version_missing_response(
    pool: &PgPool,
    id: &str,
    version_id: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    match sqlx::query("SELECT v.\"agentId\" FROM scarlett_agent_versions v JOIN scarlett_agents a ON a.id=v.\"agentId\" WHERE v.id=$1 AND a.\"authorId\"=$2")
        .bind(version_id)
        .bind(LOCAL_USER_ID)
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
        for field in VERSION_CONFIG
            .iter()
            .copied()
            .filter(|field| *field != "description" && *field != "skillsFormat")
            .chain(["changedFields", "changeMessage"])
        {
            if record
                .get(field)
                .is_some_and(|value| value.is_null() || (field == "model" && empty_model(value)))
            {
                record.remove(field);
            }
        }
    }
    version
}

pub(super) async fn editor_agents(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    published_editor_agents(pool).await
}

async fn published_editor_agents(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query("SELECT to_jsonb(a) AS parent,to_jsonb(v) AS version FROM scarlett_agents a LEFT JOIN scarlett_agent_versions v ON v.id=a.\"activeVersionId\" AND v.\"agentId\"=a.id WHERE a.status='published' AND a.\"authorId\"=$1 ORDER BY a.\"createdAt\" DESC,a.id DESC")
        .bind(LOCAL_USER_ID).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let mut parent: Value = row.get("parent");
            let id = parent.get("id").and_then(Value::as_str)?;
            if super::factory_scarlett_api_agents::agent_is_registered(id) {
                return None;
            }
            let version: Option<Value> = row.get("version");
            merged(&mut parent, version.as_ref());
            Some(parent)
        })
        .collect())
}

struct AgentListFilter {
    author_id: Option<String>,
    visibility: Option<String>,
    metadata: Option<Value>,
    favorited_only: bool,
    favorite_subject: Option<String>,
    order_field: &'static str,
    order_direction: &'static str,
}

fn single_query_value(query: Option<&str>, name: &str) -> Result<Option<String>, ()> {
    let mut values = form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .filter_map(|(key, value)| (key == name).then(|| value.into_owned()));
    let value = values.next();
    if values.next().is_some() {
        return Err(());
    }
    Ok(value)
}

fn agent_list_filter(query: Option<&str>) -> Result<AgentListFilter, ()> {
    let author_id = single_query_value(query, "authorId")?;
    let visibility = single_query_value(query, "visibility")?;
    if visibility.as_deref().is_some_and(|value| value != "public") {
        return Err(());
    }
    let favorited_only = match single_query_value(query, "favoritedOnly")?.as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        _ => return Err(()),
    };
    let favorite_subject = single_query_value(query, "pinFavoritedFor")?;
    let metadata = match single_query_value(query, "metadata")? {
        Some(value) => {
            let value: Value = serde_json::from_str(&value).map_err(|_| ())?;
            if !value.is_object() {
                return Err(());
            }
            Some(value)
        }
        None => None,
    };
    let mut field = None;
    let mut direction = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let slot = match key.as_ref() {
            "orderBy[field]" => &mut field,
            "orderBy[direction]" => &mut direction,
            _ => continue,
        };
        if slot.replace(value.into_owned()).is_some() {
            return Err(());
        }
    }
    let order_field = match field.as_deref().unwrap_or("createdAt") {
        "createdAt" => "createdAt",
        "updatedAt" => "updatedAt",
        _ => return Err(()),
    };
    let order_direction = match direction.as_deref().unwrap_or("DESC") {
        "ASC" => "ASC",
        "DESC" => "DESC",
        _ => return Err(()),
    };
    Ok(AgentListFilter {
        author_id,
        visibility,
        metadata,
        favorited_only,
        favorite_subject,
        order_field,
        order_direction,
    })
}

async fn collection_agent_page(
    pool: &PgPool,
    status: &str,
    page: usize,
    per_page: usize,
    filter: &AgentListFilter,
) -> Result<(Vec<Value>, i64), sqlx::Error> {
    let registered_ids = super::factory_scarlett_api_agents::registry()
        .get("agents")
        .and_then(Value::as_object)
        .map(|agents| agents.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let limit = i64::try_from(per_page).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let offset =
        i64::try_from(page.checked_mul(per_page).ok_or_else(|| {
            sqlx::Error::Protocol("stored agent page offset overflow".to_owned())
        })?)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let mut sql = sqlx::QueryBuilder::<Postgres>::new(
        "WITH eligible AS (SELECT a.id,a.\"createdAt\",a.\"updatedAt\",to_jsonb(a) AS parent,EXISTS(SELECT 1 FROM scarlett_favorites f WHERE f.\"entityType\"='agent' AND f.\"entityId\"=a.id AND f.\"userId\"=",
    );
    sql.push_bind(LOCAL_USER_ID)
        .push(") AS is_favorited FROM scarlett_agents a WHERE a.status=")
        .push_bind(status)
        .push(" AND NOT (a.id=ANY(")
        .push_bind(registered_ids)
        .push("))");
    match (filter.author_id.as_deref(), filter.visibility.as_deref()) {
        (Some(author), Some("public")) if author == LOCAL_USER_ID => {
            sql.push(" AND a.\"authorId\"=")
                .push_bind(author)
                .push(" AND a.visibility='public'");
        }
        (Some(author), _) if author == LOCAL_USER_ID => {
            sql.push(" AND a.\"authorId\"=").push_bind(author);
        }
        (Some(author), _) => {
            sql.push(" AND a.\"authorId\"=")
                .push_bind(author)
                .push(" AND a.visibility='public'");
        }
        (None, Some("public")) => {
            sql.push(" AND (a.\"authorId\" IS NULL OR a.visibility='public')");
        }
        (None, _) => {
            sql.push(" AND (a.\"authorId\" IS NULL OR a.\"authorId\"=")
                .push_bind(LOCAL_USER_ID)
                .push(" OR a.visibility='public')");
        }
    }
    if let Some(metadata) = &filter.metadata {
        sql.push(" AND a.metadata @> ").push_bind(metadata);
    }
    if filter.favorited_only {
        sql.push(" AND EXISTS(SELECT 1 FROM scarlett_favorites favorite WHERE favorite.\"entityType\"='agent' AND favorite.\"entityId\"=a.id AND favorite.\"userId\"=")
            .push_bind(filter.favorite_subject.as_deref().unwrap_or(LOCAL_USER_ID))
            .push(")");
    }
    sql.push("), total AS (SELECT COUNT(*) AS total FROM eligible), page AS (SELECT e.*,to_jsonb(v) AS version FROM eligible e LEFT JOIN scarlett_agent_versions v ON v.id=CASE WHEN ")
        .push_bind(status)
        .push("='draft' THEN (SELECT latest.id FROM scarlett_agent_versions latest WHERE latest.\"agentId\"=e.id ORDER BY latest.\"versionNumber\" DESC LIMIT 1) ELSE (SELECT agent.\"activeVersionId\" FROM scarlett_agents agent WHERE agent.id=e.id) END AND v.\"agentId\"=e.id ORDER BY e.\"")
        .push(filter.order_field)
        .push("\" ")
        .push(filter.order_direction)
        .push(",e.id ")
        .push(filter.order_direction)
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset)
        .push(") SELECT page.parent,page.version,page.is_favorited,total.total FROM total LEFT JOIN page ON TRUE ORDER BY page.\"")
        .push(filter.order_field)
        .push("\" ")
        .push(filter.order_direction)
        .push(" NULLS LAST,page.id ")
        .push(filter.order_direction)
        .push(" NULLS LAST");
    let rows = sql.build().fetch_all(pool).await?;
    let total = rows
        .first()
        .map(|row| row.try_get::<i64, _>("total"))
        .transpose()?
        .unwrap_or_default();
    let mut agents = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(mut parent) = row.try_get::<Option<Value>, _>("parent")? else {
            continue;
        };
        let version: Option<Value> = row.try_get("version")?;
        merged(&mut parent, version.as_ref());
        if let Some(record) = parent.as_object_mut() {
            record.insert(
                "isFavorited".to_owned(),
                Value::Bool(row.try_get("is_favorited")?),
            );
        }
        agents.push(parent);
    }
    Ok((agents, total))
}

pub(super) async fn published_agent(pool: &PgPool, id: &str) -> Result<Option<Value>, sqlx::Error> {
    Ok(get_resolved(pool, id, "published").await?.filter(|agent| {
        agent["status"] == "published"
            && agent["resolvedVersionId"].is_string()
            && readable(agent, "published")
    }))
}

pub(super) async fn editor_agent(
    pool: &PgPool,
    id: &str,
    status: &str,
    version_id: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    if status != "draft" && status != "published" {
        return Ok(None);
    }
    Ok(resolve(pool, id, status, version_id)
        .await?
        .filter(|agent| {
            owned(agent)
                && (agent["status"] == "published"
                    || (agent["status"] == "draft" && (status == "draft" || version_id.is_some())))
        }))
}

pub(super) fn mark_editor_capabilities(agent: &mut Value) {
    if let Some(record) = agent.as_object_mut() {
        record.insert("source".to_owned(), json!("stored"));
        record.insert(
            "editor".to_owned(),
            json!({"instructions":true,"tools":{"description":true},"model":true}),
        );
    }
}

async fn collection(
    pool: &PgPool,
    query: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let mut status = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key == "status" {
            if status.is_some() {
                return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
            }
            status = Some(value.into_owned());
        }
    }
    let status = status.as_deref().unwrap_or("published");
    if !matches!(status, "draft" | "published" | "archived") {
        return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
    }
    let (page, per_page) = match parse_page(query, STORED_AGENT_PAGE_SIZE as usize) {
        Ok(values) => values,
        Err(()) => return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers),
    };
    let filter = match agent_list_filter(query) {
        Ok(filter) => filter,
        Err(()) => return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers),
    };
    let (agents, total) = match collection_agent_page(pool, status, page, per_page, &filter).await {
        Ok(agents) => agents,
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let offset = (page as i64).saturating_mul(per_page as i64);
    let has_more = offset.saturating_add(per_page as i64) < total;
    native_json(
        StatusCode::OK,
        json!({"agents":agents,"total":total,"page":page,"perPage":per_page,"hasMore":has_more}),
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
    if tail.is_empty() && method == Method::GET {
        let (page, per_page) = match parse_version_page(request.uri().query()) {
            Ok(values) => values,
            Err(()) => {
                return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
            }
        };
        let (order_field, direction) = match parse_version_order(request.uri().query()) {
            Ok(order) => order,
            Err(()) => {
                return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
            }
        };
        let exists = sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM scarlett_agents WHERE id=$1 AND "authorId"=$2)"#,
        )
        .bind(id)
        .bind(LOCAL_USER_ID)
        .fetch_one(pool)
        .await;
        let exists = match exists {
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
                format!("Agent with id {id} not found"),
                headers,
            );
        }
        let (versions, total) =
            match get_versions(pool, id, order_field, direction, page, per_page).await {
                Ok(values) => values,
                Err(_) => {
                    return response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        headers,
                    );
                }
            };
        let offset = i64::try_from(page.saturating_mul(per_page)).unwrap_or(i64::MAX);
        let limit = i64::try_from(per_page).unwrap_or(i64::MAX);
        let has_more = offset.saturating_add(limit) < total;
        return native_json(
            StatusCode::OK,
            json!({
                "versions": versions,
                "total": total,
                "page": page,
                "perPage": per_page,
                "hasMore": has_more
            }),
            headers,
        );
    }
    if tail.len() == 2 && tail[1] == "compare" && method == Method::GET {
        let query = request.uri().query().map_or("", |value| value);
        let mut from = None;
        let mut to = None;
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            if key == "from" && from.is_none() {
                from = Some(value.into_owned());
            } else if key == "to" && to.is_none() {
                to = Some(value.into_owned());
            }
        }
        let (Some(from), Some(to)) = (from.as_deref(), to.as_deref()) else {
            return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
        };
        if from.is_empty() || to.is_empty() {
            return response(StatusCode::BAD_REQUEST, "Invalid query parameters", headers);
        }
        let versions = match get_all_versions(
            pool,
            id,
            VersionOrderField::VersionNumber,
            VersionOrderDirection::Desc,
        )
        .await
        {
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
        let diffs = VERSION_COMPARE_CONFIG
            .iter()
            .filter_map(|field| {
                let previous = from_version.get(*field);
                let current = to_version.get(*field);
                (previous != current).then(|| {
                    let mut diff = serde_json::Map::from_iter([("field".to_owned(), json!(field))]);
                    if let Some(value) = previous {
                        diff.insert("previousValue".to_owned(), value.clone());
                    }
                    if let Some(value) = current {
                        diff.insert("currentValue".to_owned(), value.clone());
                    }
                    Value::Object(diff)
                })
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
        "SELECT to_jsonb(v) AS version FROM scarlett_agent_versions v JOIN scarlett_agents a ON a.id=v.\"agentId\" WHERE v.id=$1 AND a.\"authorId\"=$2",
    )
    .bind(&version_id)
    .bind(LOCAL_USER_ID)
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
    response(StatusCode::NOT_FOUND, "Not Found", headers)
}

pub(super) struct Dependent {
    pub(super) id: Value,
    pub(super) name: Value,
}

pub(super) async fn referencing_dependents(
    executor: impl sqlx::Executor<'_, Database = Postgres>,
    id: &str,
) -> sqlx::Result<Vec<Dependent>> {
    let rows = sqlx::query("SELECT to_jsonb(a) AS parent,to_jsonb(v) AS version FROM scarlett_agents a LEFT JOIN scarlett_agent_versions v ON v.id=a.\"activeVersionId\" AND v.\"agentId\"=a.id WHERE a.status='published' AND (a.\"authorId\"=$1 OR a.visibility='public') ORDER BY a.\"createdAt\" DESC")
        .bind(LOCAL_USER_ID)
        .fetch_all(executor)
        .await?;
    let mut dependents = Vec::new();
    for row in rows {
        let mut record: Value = row.get("parent");
        let version: Option<Value> = row.get("version");
        merged(&mut record, version.as_ref());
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
        dependents.push(Dependent {
            id: record_id,
            name,
        });
    }
    Ok(dependents)
}

async fn dependents(pool: &PgPool, id: &str, headers: &axum::http::HeaderMap) -> Response {
    let (exists, public_target) = match sqlx::query_as::<_, (bool, bool)>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_agents WHERE id=$1 AND (\"authorId\"=$2 OR (status='published' AND visibility='public'))), EXISTS(SELECT 1 FROM scarlett_agents WHERE id=$1 AND status='published' AND visibility='public')",
    )
    .bind(id)
    .bind(LOCAL_USER_ID)
    .fetch_one(pool)
    .await
    {
        Ok(result) => result,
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
    let dependents = match referencing_dependents(pool, id).await {
        Ok(rows) => rows
            .into_iter()
            .map(|dependent| json!({"id": dependent.id, "name": dependent.name}))
            .collect::<Vec<_>>(),
        Err(_) => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let hidden_count = if public_target {
        let hidden_agents = match sqlx::query_scalar::<_, Option<Value>>(
            "SELECT v.agents FROM scarlett_agents a JOIN scarlett_agent_versions v ON v.id=a.\"activeVersionId\" AND v.\"agentId\"=a.id WHERE a.status='published' AND a.\"authorId\" IS DISTINCT FROM $1 AND a.visibility IS DISTINCT FROM 'public'",
        )
        .bind(LOCAL_USER_ID)
        .fetch_all(pool)
        .await
        {
            Ok(agents) => agents,
            Err(_) => {
                return response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        hidden_agents
            .iter()
            .filter(|agents| {
                agents
                    .as_ref()
                    .is_some_and(|agents| references_target(agents, id))
            })
            .count()
    } else {
        0
    };
    native_json(
        StatusCode::OK,
        json!({"dependents": dependents, "hiddenCount": hidden_count}),
        headers,
    )
}

const CODE_AGENT_EXPORT_FIELDS: [&str; 6] = [
    "instructions",
    "modelList",
    "tools",
    "integrationTools",
    "mcpClients",
    "requestContextSchema",
];

const VERSION_COMPARE_CONFIG: [&str; 15] = [
    "name",
    "description",
    "instructions",
    "model",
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
    let issues = snapshot_config_issues(&body);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        );
    }
    match build_export(pool, id, &body, headers).await {
        Ok(export) => native_json(
            StatusCode::OK,
            json!({
                "agentId":id, "fileName":export.file_name, "content":export.content, "config":export.config
            }),
            headers,
        ),
        Err(response) => response,
    }
}

struct AgentExport {
    file_name: String,
    content: String,
    config: Value,
}

async fn build_export(
    pool: &PgPool,
    id: &str,
    body: &serde_json::Map<String, Value>,
    headers: &axum::http::HeaderMap,
) -> Result<AgentExport, Response> {
    let code_agent = id == "code-agent";
    let stored = match get_resolved(pool, id, "draft").await {
        Ok(Some(stored)) if owned(&stored) => stored,
        Ok(None) if code_agent => Value::Object(serde_json::Map::new()),
        Ok(_) => {
            return Err(response(
                StatusCode::NOT_FOUND,
                format!("Agent with id {id} not found"),
                headers,
            ));
        }
        Err(_) => {
            return Err(response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ));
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
    let mut content = serde_json::to_string_pretty(&config).map_err(|_| {
        response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        )
    })?;
    content.push('\n');
    Ok(AgentExport {
        file_name: format!("agents/{}.json", encode_uri_component(id)),
        content,
        config,
    })
}

async fn export_body(
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Result<serde_json::Map<String, Value>, Response> {
    match read_body(request, headers).await {
        Ok(Value::Object(body)) => Ok(body),
        Ok(other) => Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", received(&other))}]}),
            headers,
        )),
        Err(response) => Err(response),
    }
}

fn type_issue(field: &str, kind: &str, value: &Value) -> Option<Value> {
    let valid = if kind == "boolean" {
        value.is_boolean()
    } else {
        value.is_string()
    };
    (!valid).then(|| json!({"field":field,"message":format!("Invalid input: expected {kind}, received {}", received(value))}))
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

fn length_issue(field: &str, value: &Value, min: Option<usize>, max: usize) -> Option<Value> {
    let len = js_trim(value.as_str()?).encode_utf16().count();
    match min {
        Some(min) if len < min => Some(json!({"field":field,"message":format!("Too small: expected string to have >={min} characters")})),
        _ => (len > max).then(|| json!({"field":field,"message":format!("Too big: expected string to have <={max} characters")})),
    }
}

fn change_message_issues(value: Option<&Value>, trim: bool) -> Vec<Value> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(text) = value.as_str() else {
        return vec![json!({
            "field":"changeMessage",
            "message":format!("Invalid input: expected string, received {}", received(value))
        })];
    };
    let text = if trim { js_trim(text) } else { text };
    let length = text.encode_utf16().count();
    if length <= 500 {
        Vec::new()
    } else {
        vec![json!({
            "field":"changeMessage",
            "message":"Too big: expected string to have <=500 characters"
        })]
    }
}

pub(super) fn version_change_message_issue(body: &Value) -> Option<Value> {
    if let Err(issue) = mutation_object(body) {
        return Some(issue);
    }
    change_message_issues(body.get("changeMessage"), false)
        .into_iter()
        .next()
}

pub(super) fn patch_change_message_issue(body: &Value) -> Option<Value> {
    change_message_issues(body.get("changeMessage"), true)
        .into_iter()
        .next()
}

fn normalize_patch_change_message(body: &mut Value) {
    if let Some(Value::String(message)) = body.get_mut("changeMessage") {
        let trimmed = js_trim(message);
        if trimmed.len() != message.len() {
            *message = trimmed.to_owned();
        }
    }
}

pub(super) fn invalid_issues(issues: Vec<Value>, headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":issues}),
        headers,
    )
}
pub(super) fn mutation_object(body: &Value) -> Result<&serde_json::Map<String, Value>, Value> {
    body.as_object().ok_or_else(|| {
        json!({
            "field":"root",
            "message":format!("Invalid input: expected object, received {}", received(body))
        })
    })
}

fn change_request_extra_issues(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let fields: [(&str, &str); 2] = [("userName", "string"), ("inspectOnly", "boolean")];
    let mut issues = fields
        .iter()
        .filter_map(|(field, kind)| {
            let value = body.get(*field)?;
            if let Some(issue) = type_issue(field, kind, value) {
                return Some(issue);
            }
            (*field == "userName")
                .then(|| length_issue(field, value, Some(1), 120))
                .flatten()
        })
        .collect::<Vec<_>>();
    issues.extend(change_message_issues(body.get("changeMessage"), true));
    issues
}

async fn open_change_request(
    pool: &PgPool,
    id: &str,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let injected = request
        .extensions()
        .get::<editor::StoredAgentEditor>()
        .cloned();
    let body = match export_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let mut issues = snapshot_config_issues(&body);
    issues.extend(change_request_extra_issues(&body));
    if !issues.is_empty() {
        return invalid_issues(issues, headers);
    }
    let Some(editor) = injected.or_else(editor::StoredAgentEditor::from_process_env) else {
        return response(
            StatusCode::BAD_REQUEST,
            "Source control provider cannot open change requests",
            headers,
        );
    };
    editor.change_request(pool, id, &body, headers).await
}

const PREVIEW_DISCRIMINATOR_MESSAGE: &str =
    "Invalid discriminator value. Expected 'text' | 'prompt_block_ref' | 'prompt_block'";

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
        Some("text") => expect_string_field(map, "content", path, issues),
        Some("prompt_block" | "prompt_block_ref") => {
            let field = if map.get("type").and_then(Value::as_str) == Some("prompt_block") {
                "content"
            } else {
                "id"
            };
            expect_string_field(map, field, path, issues);
            if let Some(rules) = map.get("rules")
                && !rule_group_valid(rules, 0)
            {
                push_issue(issues, &format!("{path}.rules"), "Invalid input");
            }
        }
        _ => push_issue(
            issues,
            &format!("{path}.type"),
            PREVIEW_DISCRIMINATOR_MESSAGE,
        ),
    }
}

async fn favorite_agent(
    pool: &PgPool,
    id: &str,
    favorited: bool,
    headers: &axum::http::HeaderMap,
) -> Response {
    let agent =
        match sqlx::query("SELECT to_jsonb(a) AS agent FROM scarlett_agents a WHERE a.id=$1")
            .bind(id)
            .fetch_optional(pool)
            .await
        {
            Ok(Some(row)) => Some(row.get::<Value, _>("agent")),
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
    if agent
        .as_ref()
        .is_some_and(|agent| !readable(agent, "published"))
    {
        return response(
            StatusCode::NOT_FOUND,
            format!("Stored agent with id {id} not found"),
            headers,
        );
    }
    match super::factory_scarlett_api_stored_extra::toggle_favorite(
        pool,
        LOCAL_USER_ID,
        "agent",
        id,
        favorited,
    )
    .await
    {
        Ok(value) => native_json(StatusCode::OK, value, headers),
        Err(sqlx::Error::RowNotFound) => response(
            StatusCode::NOT_FOUND,
            format!("Stored agent with id {id} not found"),
            headers,
        ),
        Err(_) => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn preview_instructions(
    pool: &PgPool,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let scope =
        super::factory_scarlett_api_responses::compose::scope(request.extensions()).to_owned();
    let body = match read_body(request, headers).await {
        Ok(Value::Object(body)) => body,
        Ok(other) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", received(&other))}]}),
                headers,
            );
        }
        Err(response) => return response,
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
    let blocks = body
        .get("blocks")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let empty = serde_json::Map::new();
    let context = body
        .get("context")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    match preview::resolve(pool, &scope, blocks, context).await {
        Ok(result) => native_json(StatusCode::OK, json!({"result":result}), headers),
        Err(()) => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error previewing instructions",
            headers,
        ),
    }
}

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

pub(super) fn hono_routed_path(raw: &str) -> String {
    decode_percent(&raw.replace("%25", "%2525"), is_uri_reserved)
}

pub(super) fn hono_param(raw: &str) -> String {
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

fn escape_at(bytes: &[u8], at: usize) -> Option<u8> {
    let [b'%', high, low, ..] = bytes.get(at..)? else {
        return None;
    };
    Some((hex_value(*high)? << 4) | hex_value(*low)?)
}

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
    let method = request.method().clone();
    if path == "/api/stored/agents" {
        return match method {
            Method::GET => collection(&storage.pool, request.uri().query(), &headers).await,
            Method::POST => mutations::create(&storage.pool, request, &headers).await,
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
        return preview_instructions(&storage.pool, request, &headers).await;
    }
    if segments.len() == 2
        && segments[1] == "favorite"
        && (method == Method::PUT || method == Method::DELETE)
        && !segments[0].is_empty()
    {
        return favorite_agent(
            &storage.pool,
            &hono_param(segments[0]),
            method == Method::PUT,
            &headers,
        )
        .await;
    }
    if segments.len() == 2
        && segments[1] == "change-request"
        && method == Method::POST
        && !segments[0].is_empty()
    {
        return open_change_request(&storage.pool, &hono_param(segments[0]), request, &headers)
            .await;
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
                Ok(Some(value)) if readable(&value, status) => {
                    native_json(StatusCode::OK, value, &headers)
                }
                Ok(_) => response(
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
            Method::PATCH => mutations::update(&storage.pool, id, request, &headers).await,
            Method::DELETE => mutations::agent_delete(&storage.pool, id, &headers).await,
            _ => response(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                &headers,
            ),
        };
    }
    if let Some(mutation) = mutations::VersionMutation::route(&method, &segments) {
        return mutation.handle(&storage.pool, id, request, &headers).await;
    }
    if segments.get(1) == Some(&"versions") && !(method == Method::GET && segments.len() == 3) {
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT \"authorId\" IS NOT DISTINCT FROM $2 FROM scarlett_agents WHERE id=$1",
        )
        .bind(id)
        .bind(LOCAL_USER_ID)
        .fetch_optional(&storage.pool)
        .await;
        match exists {
            Ok(None)
                if method == Method::GET
                    && segments.len() == 2
                    && super::factory_scarlett_api_agents::agent_is_registered(id) =>
            {
                return versions(&storage.pool, id, &[], method, request, &headers).await;
            }
            Ok(None | Some(false)) => {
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
