use axum::{
    body::to_bytes,
    extract::{Extension, Request},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{Executor, PgPool, Postgres, QueryBuilder};

use super::parity::mastra::{
    stored_query::QueryReader,
    stored_scope::{StoredAction, StoredResource, StoredScope},
};
use super::{ProjectReads, local_mutation_request, native_json};

pub(super) use scarlett_core::domain::stored_agent_schema::{
    received, received_or_undefined, rule_group_valid, snapshot_config_issues,
};

#[path = "factory-scarlett-api-stored-agents-editor.rs"]
pub(super) mod editor;
#[path = "factory-scarlett-api-stored-agents-export.rs"]
mod export;
#[path = "factory-scarlett-api-stored-agents-listing.rs"]
mod listing;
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
#[path = "factory-scarlett-api-stored-agents-validation.rs"]
pub(super) mod validation;
#[path = "factory-scarlett-api-stored-agents-versions.rs"]
mod versions;

const BODY_LIMIT: usize = 4_718_592;
const SCOPE_MIGRATION: &str = include_str!("../../../../migrations/0340-stored-resource-scope.sql");
const CONFIG: [&str; 23] = [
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
    "knowledge",
    "scopes",
];
const VERSION_CONFIG: [&str; 24] = [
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
    "knowledge",
    "scopes",
];
const CREATE_FAVORITES: &str = "CREATE TABLE IF NOT EXISTS scarlett_favorites (\"userId\" TEXT NOT NULL,\"entityType\" TEXT NOT NULL,\"entityId\" TEXT NOT NULL,\"createdAt\" TIMESTAMP WITHOUT TIME ZONE NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT now(),PRIMARY KEY (\"userId\",\"entityType\",\"entityId\"))";
const CREATE_AGENTS: &str = "CREATE TABLE IF NOT EXISTS scarlett_agents (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,visibility TEXT,metadata JSONB,\"favoriteCount\" INTEGER DEFAULT 0,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const CREATE_AGENT_VERSIONS: &str = "CREATE TABLE IF NOT EXISTS scarlett_agent_versions (id TEXT PRIMARY KEY NOT NULL,\"agentId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,instructions TEXT NOT NULL,model JSONB NOT NULL,\"modelList\" JSONB,tools JSONB,\"defaultOptions\" JSONB,workflows JSONB,agents JSONB,\"integrationTools\" JSONB,\"toolProviders\" JSONB,\"inputProcessors\" JSONB,\"outputProcessors\" JSONB,memory JSONB,scorers JSONB,\"mcpClients\" JSONB,\"requestContextSchema\" JSONB,workspace JSONB,skills JSONB,\"skillsFormat\" TEXT,durable JSONB,browser JSONB,knowledge JSONB,scopes JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const KNOWLEDGE_CONFIG_MIGRATION: &str =
    include_str!("../../../../migrations/0468-agent-knowledge-config.sql");

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(CREATE_AGENTS).execute(pool).await?;
    sqlx::query(CREATE_AGENT_VERSIONS).execute(pool).await?;
    sqlx::query(CREATE_FAVORITES).execute(pool).await?;
    sqlx::raw_sql(KNOWLEDGE_CONFIG_MIGRATION)
        .execute(pool)
        .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS idx_favorites_entity ON scarlett_favorites (\"entityType\", \"entityId\")").execute(pool).await?;
    scope_schema(pool).await
}

pub(crate) async fn scope_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCOPE_MIGRATION).execute(pool).await?;
    Ok(())
}

pub(super) fn storage_failure(error: &sqlx::Error, headers: &axum::http::HeaderMap) -> Response {
    tracing::error!(%error, "stored agent storage failed");
    response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}

fn denied(headers: &axum::http::HeaderMap) -> Response {
    response(StatusCode::NOT_FOUND, "Not found", headers)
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
        .map_err(|_| {
            response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                headers,
            )
        })?;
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

fn decode_instructions(record: &mut serde_json::Map<String, Value>) {
    if let Some(Value::String(text)) = record.get("instructions")
        && text.starts_with('[')
        && let Ok(blocks @ Value::Array(_)) = serde_json::from_str(text)
    {
        record.insert("instructions".to_owned(), blocks);
    }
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
    for hidden in ["createdAtZ", "updatedAtZ", "org_id", "project_id"] {
        record.remove(hidden);
    }
    decode_instructions(record);
    if record.get("metadata").is_some_and(Value::is_null) {
        record.remove("metadata");
    }
}

const RESOLVED_VERSION: &str = r#"(SELECT to_jsonb(v) FROM scarlett_agent_versions v
    WHERE v.org_id=a.org_id AND v.project_id=a.project_id AND v."agentId"=a.id"#;

pub(super) async fn resolve_in<'e>(
    db: impl Executor<'e, Database = Postgres>,
    scope: &StoredScope,
    id: &str,
    status: &str,
    version_id: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    if id.contains('\0') || version_id.is_some_and(|version| version.contains('\0')) {
        return Ok(None);
    }
    let row: Option<(Value, Option<Value>)> = sqlx::query_as(&format!(
        r#"SELECT to_jsonb(a), {RESOLVED_VERSION} AND ($3::text IS NULL OR v.id=$3)
             ORDER BY ($2::text<>'draft' AND v.id=a."activeVersionId") IS TRUE DESC,
                      v."versionNumber" DESC LIMIT 1)
           FROM scarlett_agents a WHERE a.id=$1 AND a.org_id=$4 AND a.project_id=$5::uuid"#
    ))
    .bind(id)
    .bind(status)
    .bind(version_id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .fetch_optional(db)
    .await?;
    Ok(row
        .filter(|(_, version)| version_id.is_none() || version.is_some())
        .map(|(mut agent, version)| {
            merged(&mut agent, version.as_ref());
            agent
        }))
}

pub(super) async fn get_resolved_in(
    pool: &PgPool,
    scope: Option<&StoredScope>,
    id: &str,
    status: &str,
) -> Result<Option<Value>, sqlx::Error> {
    match scope {
        Some(scope) => resolve_in(pool, scope, id, status, None).await,
        None => Ok(None),
    }
}

#[derive(sqlx::FromRow)]
struct Head {
    owner: Option<String>,
    status: String,
    visibility: Option<String>,
}

impl Head {
    fn of(agent: &Value) -> Self {
        let text = |key: &str| agent[key].as_str().map(str::to_owned);
        Self {
            owner: text("authorId"),
            status: text("status").unwrap_or_default(),
            visibility: text("visibility"),
        }
    }

    async fn load(
        db: impl Executor<'_, Database = Postgres>,
        scope: &StoredScope,
        id: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        if id.contains('\0') {
            return Ok(None);
        }
        sqlx::query_as(
            r#"SELECT "authorId" AS owner, status, visibility FROM scarlett_agents
               WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        )
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(db)
        .await
    }

    fn public_and_published(&self) -> bool {
        self.status == "published" && self.visibility.as_deref() == Some("public")
    }

    fn allows(
        &self,
        scope: &StoredScope,
        action: StoredAction,
        id: &str,
        published_view: bool,
    ) -> bool {
        scope.allows(
            StoredResource::Agents,
            action,
            id,
            self.owner.as_deref(),
            published_view && self.public_and_published(),
        )
    }
}

fn parsed_version(mut version: Value) -> Value {
    if let Some(record) = version.as_object_mut() {
        for hidden in ["createdAtZ", "org_id", "project_id"] {
            record.remove(hidden);
        }
        decode_instructions(record);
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

pub(super) async fn editor_agents_in(
    pool: &PgPool,
    scope: Option<&StoredScope>,
    status: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let Some(scope) = scope else {
        return Ok(Vec::new());
    };
    let drafts = status == "draft";
    let mut sql = QueryBuilder::<Postgres>::new("SELECT to_jsonb(a),");
    sql.push(RESOLVED_VERSION)
        .push(" ORDER BY ((NOT ")
        .push_bind(drafts)
        .push(" OR (a.\"authorId\" IS NOT NULL AND a.\"authorId\"<>")
        .push_bind(scope.user_id())
        .push(
            ")) AND v.id=a.\"activeVersionId\") IS TRUE DESC,v.\"versionNumber\" DESC LIMIT 1) \
             FROM scarlett_agents a WHERE ",
        );
    scope.push(&mut sql, "a");
    sql.push(" AND (a.\"authorId\" IS NULL OR a.\"authorId\"=")
        .push_bind(scope.user_id());
    if drafts {
        sql.push(" OR (a.visibility='public' AND a.status='published'))");
    } else {
        sql.push(") AND a.status='published'");
    }
    sql.push(" ORDER BY a.\"createdAt\" DESC,a.id ASC");
    let rows = sql
        .build_query_as::<(Value, Option<Value>)>()
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(mut agent, version)| {
            if super::factory_scarlett_api_agents::agent_is_registered(agent["id"].as_str()?) {
                return None;
            }
            merged(&mut agent, version.as_ref());
            Some(agent)
        })
        .collect())
}

pub(super) async fn published_agent_in(
    pool: &PgPool,
    scope: Option<&StoredScope>,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(scope) = scope else {
        return Ok(None);
    };
    Ok(resolve_in(pool, scope, id, "published", None)
        .await?
        .filter(|agent| {
            agent["status"] == "published"
                && agent["resolvedVersionId"].is_string()
                && Head::of(agent).allows(scope, StoredAction::Read, id, true)
        }))
}

pub(super) async fn editor_agent_in(
    pool: &PgPool,
    scope: Option<&StoredScope>,
    id: &str,
    status: &str,
    version_id: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(scope) = scope.filter(|_| matches!(status, "draft" | "published")) else {
        return Ok(None);
    };
    Ok(resolve_in(pool, scope, id, status, version_id)
        .await?
        .filter(|agent| {
            Head::of(agent).allows(scope, StoredAction::Edit, id, false)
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

const SNAPSHOT_CONFIG_FIELDS: [&str; 23] = [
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
    "knowledge",
    "scopes",
];

fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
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

async fn agent(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    query: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let mut reader = QueryReader::new(query);
    let status = reader.status().unwrap_or("published");
    if let Err(refused) = reader.finish(headers) {
        return *refused;
    }
    let mut agent = match resolve_in(pool, scope, id, status, None).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return missing(id, headers),
        Err(error) => return storage_failure(&error, headers),
    };
    if !Head::of(&agent).allows(scope, StoredAction::Read, id, status != "draft") {
        return denied(headers);
    }
    let favorited = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM scarlett_favorites WHERE org_id=$1 AND project_id=$2::uuid
           AND "entityType"='agent' AND "entityId"=$3 AND "userId"=$4)"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(id)
    .bind(scope.user_id())
    .fetch_one(pool)
    .await;
    match favorited {
        Ok(favorited) => {
            agent["isFavorited"] = json!(favorited);
            native_json(StatusCode::OK, agent, headers)
        }
        Err(error) => storage_failure(&error, headers),
    }
}

fn missing(id: &str, headers: &axum::http::HeaderMap) -> Response {
    response(
        StatusCode::NOT_FOUND,
        format!("Stored agent with id {id} not found"),
        headers,
    )
}

async fn favorite_agent(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    favorited: bool,
    headers: &axum::http::HeaderMap,
) -> Response {
    match super::factory_scarlett_api_stored_extra::toggle_favorite(
        pool,
        scope,
        StoredResource::Agents,
        id,
        favorited,
    )
    .await
    {
        Ok(value) => native_json(StatusCode::OK, value, headers),
        Err(sqlx::Error::RowNotFound) => missing(id, headers),
        Err(error) => storage_failure(&error, headers),
    }
}

async fn preview_instructions(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let resource =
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
    match preview::resolve(pool, scope, &resource, blocks, context).await {
        Ok(result) => native_json(StatusCode::OK, json!({"result":result}), headers),
        Err(()) => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error previewing instructions",
            headers,
        ),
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
    if !super::raw_uri(&request)
        .path()
        .starts_with("/api/stored/agents")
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
    let scope = match StoredScope::require(&storage.pool, &request, &headers).await {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let path = super::raw_uri(&request).path();
    let method = request.method().clone();
    let publish_action = path
        .rsplit('/')
        .next()
        .is_some_and(|operation| matches!(operation, "activate" | "restore"));
    let action = match method {
        Method::GET => "read",
        Method::DELETE => "delete",
        Method::POST if publish_action => "publish",
        _ => "write",
    };
    if let Err(refused) = scope.permit(StoredResource::Agents, action, &headers) {
        return *refused;
    }
    let pool = &storage.pool;
    let query = request.uri().query().map(str::to_owned);
    let query = query.as_deref();
    let not_allowed = || {
        response(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            &headers,
        )
    };
    if path == "/api/stored/agents" {
        return match method {
            Method::GET => listing::collection(pool, &scope, query, &headers).await,
            Method::POST => mutations::create(pool, &scope, request, &headers).await,
            _ => not_allowed(),
        };
    }
    let segments = path
        .strip_prefix("/api/stored/agents/")
        .map(|tail| tail.split('/').collect::<Vec<_>>())
        .unwrap_or_default();
    if method == Method::POST && segments == ["preview-instructions"] {
        return preview_instructions(pool, &scope, request, &headers).await;
    }
    let Some(raw_id) = segments.first().filter(|id| !id.is_empty()) else {
        return response(StatusCode::NOT_FOUND, "Not Found", &headers);
    };
    let id = hono_param(raw_id);
    if id.contains('\0') {
        return missing(&id, &headers);
    }
    let id = id.as_str();
    match (method.as_str(), &segments[1..]) {
        ("GET", []) => agent(pool, &scope, id, query, &headers).await,
        ("PATCH", []) => mutations::update(pool, &scope, id, request, &headers).await,
        ("DELETE", []) => mutations::agent_delete(pool, &scope, id, &headers).await,
        (_, []) => not_allowed(),
        ("GET", ["dependents"]) => export::dependents(pool, &scope, id, &headers).await,
        ("POST", ["export"]) => export::export(pool, &scope, id, request, &headers).await,
        ("POST", ["change-request"]) => {
            export::open_change_request(pool, &scope, id, request, &headers).await
        }
        ("PUT" | "DELETE", ["favorite"]) => {
            favorite_agent(pool, &scope, id, method == Method::PUT, &headers).await
        }
        ("GET", ["versions"]) => versions::list(pool, &scope, id, query, &headers).await,
        ("POST", ["versions"]) => {
            mutations::create_version(pool, &scope, id, request, &headers).await
        }
        ("GET", ["versions", "compare"]) => {
            versions::compare(pool, &scope, id, query, &headers).await
        }
        ("GET", ["versions", version]) => {
            versions::get(pool, &scope, id, &hono_param(version), &headers).await
        }
        ("DELETE", ["versions", version]) => {
            mutations::delete_version(pool, &scope, id, &hono_param(version), &headers).await
        }
        ("POST", ["versions", version, "activate"]) => {
            let prompts = validation::prompt_scope(request.extensions());
            mutations::activate(pool, &scope, &prompts, id, &hono_param(version), &headers).await
        }
        ("POST", ["versions", version, "restore"]) => {
            mutations::restore(pool, &scope, id, &hono_param(version), &headers).await
        }
        _ => super::factory_route_registry::not_found(&headers),
    }
}
