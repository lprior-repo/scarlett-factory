use axum::{
    extract::{Extension, Request},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::{ProjectReads, local_mutation_request, native_json};
#[path = "factory-scarlett-api-stored-resources-versions.rs"]
mod version_routes;

use super::factory_scarlett_api_responses::compose::{SCOPE_KEY, scope};
use super::factory_scarlett_api_stored_agents::{invalid_body, read_body};
use super::factory_request_auth::resolve_request_auth;
const PROMPT_FIELDS: [&str; 5] = [
    "name",
    "description",
    "content",
    "rules",
    "requestContextSchema",
];
const SCORER_FIELDS: [&str; 8] = [
    "name",
    "description",
    "type",
    "model",
    "instructions",
    "scoreRange",
    "presetConfig",
    "defaultSampling",
];
const CREATE_PROMPT_BLOCKS: &str = "CREATE TABLE IF NOT EXISTS scarlett_prompt_blocks (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const CREATE_PROMPT_BLOCK_VERSIONS: &str = "CREATE TABLE IF NOT EXISTS scarlett_prompt_block_versions (id TEXT PRIMARY KEY NOT NULL,\"blockId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,content TEXT NOT NULL,rules JSONB,\"requestContextSchema\" JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const CREATE_SCORERS: &str = "CREATE TABLE IF NOT EXISTS scarlett_scorer_definitions (id TEXT PRIMARY KEY NOT NULL,status TEXT NOT NULL,\"activeVersionId\" TEXT,\"authorId\" TEXT,\"organizationId\" TEXT,\"projectId\" TEXT,metadata JSONB,\"createdAt\" TIMESTAMP NOT NULL,\"updatedAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(),\"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW())";
const CREATE_SCORER_VERSIONS: &str = "CREATE TABLE IF NOT EXISTS scarlett_scorer_definition_versions (id TEXT PRIMARY KEY NOT NULL,\"scorerDefinitionId\" TEXT NOT NULL,\"versionNumber\" INTEGER NOT NULL,name TEXT NOT NULL,description TEXT,type TEXT NOT NULL,model JSONB,instructions TEXT,\"scoreRange\" JSONB,\"presetConfig\" JSONB,\"defaultSampling\" JSONB,\"changedFields\" JSONB,\"changeMessage\" TEXT,\"createdAt\" TIMESTAMP NOT NULL,\"createdAtZ\" TIMESTAMPTZ DEFAULT NOW())";

#[derive(Default)]
pub(super) struct Readiness(tokio::sync::OnceCell<()>);

pub(super) async fn ensure_tables(pool: &PgPool, readiness: &Readiness) -> Result<(), sqlx::Error> {
    readiness
        .0
        .get_or_try_init(|| async {
            for ddl in [
                CREATE_PROMPT_BLOCKS,
                CREATE_PROMPT_BLOCK_VERSIONS,
                CREATE_SCORERS,
                CREATE_SCORER_VERSIONS,
            ] {
                sqlx::query(ddl).execute(pool).await?;
            }
            sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS idx_prompt_block_versions_block_version ON scarlett_prompt_block_versions (\"blockId\", \"versionNumber\")").execute(pool).await?;
            sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS idx_scorer_definition_versions_def_version ON scarlett_scorer_definition_versions (\"scorerDefinitionId\", \"versionNumber\")").execute(pool).await?;
            Ok(())
        })
        .await
        .map(|_| ())
}

#[derive(Clone, Copy)]
enum Kind {
    Prompt,
    Scorer,
}

impl Kind {
    fn root(self) -> &'static str {
        match self {
            Self::Prompt => "/api/stored/prompt-blocks",
            Self::Scorer => "/api/stored/scorers",
        }
    }
    fn table(self) -> &'static str {
        match self {
            Self::Prompt => "scarlett_prompt_blocks",
            Self::Scorer => "scarlett_scorer_definitions",
        }
    }
    fn versions(self) -> &'static str {
        match self {
            Self::Prompt => "scarlett_prompt_block_versions",
            Self::Scorer => "scarlett_scorer_definition_versions",
        }
    }
    fn parent_column(self) -> &'static str {
        match self {
            Self::Prompt => "blockId",
            Self::Scorer => "scorerDefinitionId",
        }
    }
    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Prompt => &PROMPT_FIELDS,
            Self::Scorer => &SCORER_FIELDS,
        }
    }
    fn collection_key(self) -> &'static str {
        match self {
            Self::Prompt => "promptBlocks",
            Self::Scorer => "scorerDefinitions",
        }
    }
    fn noun(self) -> &'static str {
        match self {
            Self::Prompt => "Prompt block",
            Self::Scorer => "Scorer definition",
        }
    }
    fn with_has_draft(self) -> bool {
        matches!(self, Self::Prompt)
    }
    fn list_default_status(self) -> Option<&'static str> {
        match self {
            Self::Prompt => None,
            Self::Scorer => Some("published"),
        }
    }
    fn required_config(self) -> &'static [&'static str] {
        match self {
            Self::Prompt => &["name", "content"],
            Self::Scorer => &["name", "type"],
        }
    }
}

fn error(
    status: StatusCode,
    message: impl Into<String>,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(status, json!({"error": message.into()}), headers)
}

fn invalid_status(status: Option<&str>, headers: &axum::http::HeaderMap) -> Option<Response> {
    status
        .filter(|status| !matches!(*status, "draft" | "published" | "archived"))
        .map(|_| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"status","message":"Invalid option: expected one of \"draft\"|\"published\"|\"archived\""}]}),
                headers,
            )
        })
}

fn response_config(kind: Kind, value: &Value) -> Value {
    super::factory_scarlett_api_stored_extra::response_version_fields(
        value.clone(),
        kind.fields(),
        Some("description"),
    )
}

fn config_from_version(kind: Kind, version: &Value) -> Value {
    let mut config = Map::new();
    for field in kind.fields() {
        if let Some(value) = version.get(*field) {
            config.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(config)
}

fn changed_fields(kind: Kind, previous: Option<&Value>, current: &Value) -> Vec<Value> {
    kind.fields()
        .iter()
        .filter(|field| {
            previous
                .and_then(|version| version.get(**field))
                .filter(|value| !value.is_null())
                != current.get(**field).filter(|value| !value.is_null())
        })
        .map(|field| json!(field))
        .collect()
}

fn merge_resolved(kind: Kind, parent: &mut Value, version: &Value, has_draft: bool) {
    if let (Some(record), Some(config)) = (parent.as_object_mut(), version.as_object()) {
        for field in kind.fields() {
            if let Some(value) = config.get(*field)
                && (!value.is_null() || *field == "description")
            {
                record.insert((*field).to_owned(), value.clone());
            }
        }
        if let Some(version_id) = version.get("id") {
            record.insert("resolvedVersionId".to_owned(), version_id.clone());
        }
        if record.get("metadata").is_some_and(Value::is_null) {
            record.remove("metadata");
        }
        record.remove("createdAtZ");
        record.remove("updatedAtZ");
        if kind.with_has_draft() {
            record.insert("hasDraft".to_owned(), Value::Bool(has_draft));
        }
    }
}

fn prompt_scope_for(kind: Kind, extensions: &axum::http::Extensions) -> Option<String> {
    matches!(kind, Kind::Prompt).then(|| scope(extensions).to_owned())
}

async fn latest_version(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    prompt_scope: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let sql = format!(
        "SELECT to_jsonb(v) AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC LIMIT 1",
        kind.versions(),
        kind.parent_column(),
        kind.table(),
        kind.parent_column()
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(|row| response_config(kind, &row.get("version"))))
}

async fn get_version(
    pool: &PgPool,
    kind: Kind,
    parent_id: &str,
    id: &str,
    prompt_scope: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let sql = format!(
        "SELECT to_jsonb(v) AS version FROM {} v WHERE v.id=$1 AND v.\"{}\"=$2 AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $4::text = to_jsonb($3::text)))",
        kind.versions(),
        kind.parent_column(),
        kind.table(),
        kind.parent_column()
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(parent_id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_optional(pool)
        .await
        .map(|row| row.map(|row| response_config(kind, &row.get("version"))))
}

fn resolved_select(kind: Kind, draft: bool) -> String {
    let versions = kind.versions();
    let parent = kind.parent_column();
    let table = kind.table();
    let (selection, active) = if draft {
        ("to_jsonb(latest)", String::new())
    } else {
        (
            "COALESCE(to_jsonb(active),to_jsonb(latest))",
            format!(
                r#"LEFT JOIN {versions} active ON active.id=p."activeVersionId" AND active."{parent}"=p.id"#
            ),
        )
    };
    format!(
        r#"SELECT to_jsonb(p) AS parent,{selection} AS version,latest.id AS latest_id
           FROM {table} p {active}
           LEFT JOIN LATERAL (SELECT * FROM {versions} v WHERE v."{parent}"=p.id
                              ORDER BY v."versionNumber" DESC LIMIT 1) latest ON TRUE"#
    )
}

fn resolved_row(kind: Kind, row: sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let mut parent: Value = row.try_get("parent")?;
    let version: Option<Value> = row.try_get("version")?;
    let latest_id: Option<&str> = row.try_get("latest_id")?;
    let active_id = parent.get("activeVersionId").and_then(Value::as_str);
    let has_draft = latest_id.is_some_and(|id| Some(id) != active_id);
    if let Some(version) = version {
        merge_resolved(kind, &mut parent, &version, has_draft);
    } else if let Some(record) = parent.as_object_mut() {
        record.remove("createdAtZ");
        record.remove("updatedAtZ");
        if record.get("metadata").is_some_and(Value::is_null) {
            record.remove("metadata");
        }
        if kind.with_has_draft() {
            record.insert("hasDraft".to_owned(), Value::Bool(has_draft));
        }
    }
    Ok(parent)
}

async fn get_resolved(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    status: &str,
    prompt_scope: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let sql = format!(
        "{} WHERE p.id=$1 AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text))",
        resolved_select(kind, status == "draft")
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_optional(pool)
        .await?
        .map(|row| resolved_row(kind, row))
        .transpose()
}

async fn create_version(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    config: &Value,
    message: Option<&str>,
    changed: Value,
    prompt_scope: Option<&str>,
    scorer_org: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let parent_sql = match kind {
        Kind::Prompt => format!(
            "SELECT id FROM {} WHERE id=$1 AND status='draft' AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)) FOR UPDATE",
            kind.table()
        ),
        Kind::Scorer => format!(
            "SELECT id FROM {} WHERE id=$1 AND status='draft' AND \"organizationId\"=$2 FOR UPDATE",
            kind.table()
        ),
    };
    let parent = match kind {
        Kind::Prompt => sqlx::query(&parent_sql)
            .bind(id)
            .bind(prompt_scope)
            .bind(SCOPE_KEY)
            .fetch_optional(&mut *tx)
            .await?,
        Kind::Scorer => sqlx::query(&parent_sql)
            .bind(id)
            .bind(scorer_org.ok_or(sqlx::Error::RowNotFound)?)
            .fetch_optional(&mut *tx)
            .await?,
    };
    if parent.is_none() {
        return Err(sqlx::Error::RowNotFound);
    }
    let version = create_version_in(&mut tx, kind, id, config, message, changed).await?;
    tx.commit().await?;
    Ok(version)
}

async fn create_version_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kind: Kind,
    id: &str,
    config: &Value,
    message: Option<&str>,
    changed: Value,
) -> Result<Value, sqlx::Error> {
    let fields = kind.fields();
    let config_exprs = fields
        .iter()
        .map(|field| {
            if matches!(
                *field,
                "name" | "description" | "content" | "type" | "instructions"
            ) {
                format!("$2::jsonb ->> '{field}'")
            } else {
                format!("$2::jsonb -> '{field}'")
            }
        })
        .collect::<Vec<_>>();
    let mut columns = vec![
        "id".to_owned(),
        format!("\"{}\"", kind.parent_column()),
        "\"versionNumber\"".to_owned(),
    ];
    columns.extend(fields.iter().map(|field| format!("\"{field}\"")));
    columns.extend([
        "\"changedFields\"".to_owned(),
        "\"changeMessage\"".to_owned(),
        "\"createdAt\"".to_owned(),
    ]);
    let mut values = vec![
        "gen_random_uuid()::text".to_owned(),
        "$1".to_owned(),
        format!(
            "COALESCE((SELECT MAX(\"versionNumber\")+1 FROM {} WHERE \"{}\"=$1),1)::int",
            kind.versions(),
            kind.parent_column()
        ),
    ];
    values.extend(config_exprs);
    values.extend(["$3::jsonb".to_owned(), "$4".to_owned(), "now()".to_owned()]);
    let sql = format!(
        "INSERT INTO {} ({}) SELECT {} RETURNING to_jsonb({}.*)",
        kind.versions(),
        columns.join(","),
        values.join(","),
        kind.versions()
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(config)
        .bind(changed)
        .bind(message)
        .fetch_one(&mut **tx)
        .await
        .map(|row| response_config(kind, &row.get(0)))
}

async fn list_versions(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    prompt_scope: Option<&str>,
) -> Result<Vec<Value>, sqlx::Error> {
    let sql = format!(
        "SELECT to_jsonb(v) AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC",
        kind.versions(),
        kind.parent_column(),
        kind.table(),
        kind.parent_column()
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_all(pool)
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| response_config(kind, &row.get("version")))
                .collect()
        })
}

fn query_param<'a>(query: Option<&'a str>, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    query?
        .split('&')
        .find_map(|pair| pair.strip_prefix(prefix.as_str()))
}

fn page_params(query: Option<&str>, default_per_page: usize) -> (usize, usize) {
    let page = query_param(query, "page")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let per_page = query_param(query, "perPage")
        .and_then(|value| value.parse().ok())
        .unwrap_or(default_per_page)
        .clamp(1, 1000);
    (page, per_page)
}

fn page_metadata(total: usize, page: usize, per_page: usize, has_more: bool) -> Value {
    json!({"total":total,"page":page,"perPage":per_page,"hasMore":has_more})
}

async fn collection(
    pool: &PgPool,
    kind: Kind,
    query: Option<String>,
    prompt_scope: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let status = query_param(query.as_deref(), "status").or_else(|| kind.list_default_status());
    if let Some(response) = invalid_status(status, headers) {
        return response;
    }
    let count_sql = format!(
        "SELECT COUNT(*) FROM {} p WHERE ($1::text IS NULL OR p.status=$1) AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text))",
        kind.table()
    );
    let count = sqlx::query_scalar::<_, i64>(&count_sql)
        .bind(status)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_one(pool)
        .await;
    let total = match count {
        Ok(total) => total as usize,
        Err(cause) => {
            eprintln!("Stored-resource list count failed: {cause}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let (page, per_page) = page_params(query.as_deref(), 100);
    let offset = page.saturating_mul(per_page);
    let order = if query_param(query.as_deref(), "orderBy")
        .is_some_and(|value| value.contains("updatedAt"))
    {
        "updatedAt"
    } else {
        "createdAt"
    };
    let direction =
        if query_param(query.as_deref(), "orderBy").is_some_and(|value| value.contains("ASC")) {
            "ASC"
        } else {
            "DESC"
        };
    let sql = format!(
        "{} WHERE ($1::text IS NULL OR p.status=$1) AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text)) ORDER BY p.\"{}\" {} LIMIT {} OFFSET {}",
        resolved_select(kind, status == Some("draft")),
        order,
        direction,
        per_page,
        offset
    );
    let rows = sqlx::query(&sql)
        .bind(status)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_all(pool)
        .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(cause) => {
            eprintln!("Stored-resource list query failed: {cause}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let items = rows
        .into_iter()
        .map(|row| resolved_row(kind, row))
        .collect::<Result<Vec<_>, sqlx::Error>>();
    let items = match items {
        Ok(items) => items,
        Err(cause) => {
            tracing::error!(%cause, "Could not decode stored resource list");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let has_more = offset.saturating_add(items.len()) < total;
    let mut payload = page_metadata(total, page, per_page, has_more);
    payload[kind.collection_key()] = json!(items);
    native_json(StatusCode::OK, payload, headers)
}

async fn create(
    pool: &PgPool,
    kind: Kind,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let prompt_scope = prompt_scope_for(kind, request.extensions());
    let scorer_auth = match kind {
        Kind::Prompt => None,
        Kind::Scorer => match resolve_request_auth(&request) {
            Ok(auth) => Some(auth),
            Err(_) => return error(StatusCode::UNAUTHORIZED, "unauthorized", headers),
        },
    };
    let body = match read_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if kind
        .required_config()
        .iter()
        .any(|field| body.get(*field).and_then(Value::as_str).is_none())
    {
        return invalid_body(headers);
    }
    let name = body.get("name").and_then(Value::as_str).unwrap_or_default();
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
        return error(
            StatusCode::BAD_REQUEST,
            format!(
                "Could not derive {} ID from name. Please provide an explicit id.",
                if matches!(kind, Kind::Prompt) {
                    "prompt block"
                } else {
                    "scorer definition"
                }
            ),
            headers,
        );
    }
    let (sql, org) = match &scorer_auth {
        Some(auth) => (
            r#"INSERT INTO scarlett_scorer_definitions (id,status,"authorId",metadata,"organizationId","createdAt","updatedAt") VALUES ($1,'draft',$2,$3,$4,now(),now()) ON CONFLICT (id) DO NOTHING"#,
            Some(auth.org_id.as_str()),
        ),
        None => (
            r#"INSERT INTO scarlett_prompt_blocks (id,status,"authorId",metadata,"createdAt","updatedAt") VALUES ($1,'draft',$2,$3,now(),now()) ON CONFLICT (id) DO NOTHING"#,
            None,
        ),
    };
    let scoped = prompt_scope
        .as_deref()
        .map(|scope| scoped_metadata(body.get("metadata"), scope));
    let insert = sqlx::query(sql)
        .bind(&id)
        .bind(body.get("authorId").and_then(Value::as_str))
        .bind(scoped.as_ref().or_else(|| body.get("metadata")));
    let insert = match org {
        Some(org) => insert.bind(org),
        None => insert,
    };
    match insert.execute(pool).await {
        Ok(result) if result.rows_affected() == 1 => (),
        Ok(_) => {
            return error(
                StatusCode::CONFLICT,
                format!("{} with id {id} already exists", kind.noun()),
                headers,
            );
        }
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let changed = Value::Array(kind.fields().iter().map(|field| json!(field)).collect());
    if create_version(
        pool,
        kind,
        &id,
        &body,
        Some("Initial version"),
        changed,
        prompt_scope.as_deref(),
        scorer_auth.as_ref().map(|auth| auth.org_id.as_str()),
    )
    .await
    .is_err()
    {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match get_resolved(pool, kind, &id, "draft", prompt_scope.as_deref()).await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        _ => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

fn scoped_metadata(metadata: Option<&Value>, scope: &str) -> Value {
    let mut metadata = metadata
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    metadata.insert(SCOPE_KEY.to_owned(), json!(scope));
    Value::Object(metadata)
}

fn prompt_not_found(headers: &axum::http::HeaderMap) -> Response {
    error(StatusCode::NOT_FOUND, "Stored resource not found", headers)
}

async fn update(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Response {
    let prompt_scope = prompt_scope_for(kind, request.extensions());
    let scorer_org = if matches!(kind, Kind::Scorer) {
        match resolve_request_auth(&request) {
            Ok(auth) => Some(auth.org_id),
            Err(_) => return error(StatusCode::UNAUTHORIZED, "unauthorized", headers),
        }
    } else {
        None
    };
    let body = match read_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let parent_sql = match kind {
        Kind::Prompt => format!(
            "SELECT id FROM {} WHERE id=$1 AND status='draft' AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)) FOR UPDATE",
            kind.table()
        ),
        Kind::Scorer => format!(
            "SELECT id FROM {} WHERE id=$1 AND status='draft' AND \"organizationId\"=$2 FOR UPDATE",
            kind.table()
        ),
    };
    let parent_exists = match kind {
        Kind::Prompt => sqlx::query(&parent_sql)
            .bind(id)
            .bind(prompt_scope.as_deref())
            .bind(SCOPE_KEY)
            .fetch_optional(&mut *tx)
            .await,
        Kind::Scorer => sqlx::query(&parent_sql)
            .bind(id)
            .bind(scorer_org.as_deref())
            .fetch_optional(&mut *tx)
            .await,
    };
    match parent_exists {
        Ok(Some(_)) => (),
        Ok(None) => {
            return if prompt_scope.is_some() {
                prompt_not_found(headers)
            } else {
                error(
                    StatusCode::NOT_FOUND,
                    format!("Stored {} with id {id} not found", kind.noun()),
                    headers,
                )
            };
        }
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let resolved_sql = format!(
        "{} WHERE p.id=$1 AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text))",
        resolved_select(kind, true)
    );
    let parent = match sqlx::query(&resolved_sql)
        .bind(id)
        .bind(prompt_scope.as_deref())
        .bind(SCOPE_KEY)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(row)) => match resolved_row(kind, row) {
            Ok(value) => value,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        },
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                format!("Stored {} with id {id} not found", kind.noun()),
                headers,
            );
        }
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if let Some(scope) = prompt_scope.as_deref()
        && parent["metadata"][SCOPE_KEY].as_str() != Some(scope)
    {
        return prompt_not_found(headers);
    }
    let latest_sql = format!(
        "SELECT to_jsonb(v) AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC LIMIT 1",
        kind.versions(),
        kind.parent_column(),
        kind.table(),
        kind.parent_column()
    );
    let latest = match sqlx::query(&latest_sql)
        .bind(id)
        .bind(prompt_scope.as_deref())
        .bind(SCOPE_KEY)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(row) => row.map(|row| response_config(kind, &row.get("version"))),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let previous = latest
        .as_ref()
        .map(|value| config_from_version(kind, value))
        .unwrap_or_else(|| json!({}));
    let patch = body.as_object();
    if patch.is_none() && matches!(kind, Kind::Scorer) {
        return invalid_body(headers);
    }
    let mut config = previous.as_object().cloned().unwrap_or_default();
    if let Some(patch) = patch {
        for field in kind.fields() {
            if let Some(value) = patch.get(*field) {
                config.insert((*field).to_owned(), value.clone());
            }
        }
    }
    let config = Value::Object(config);
    let changed = changed_fields(kind, latest.as_ref(), &config);
    let metadata = body.get("metadata").map(|metadata| {
        let old = parent
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let patch = metadata.as_object().cloned().unwrap_or_default();
        let mut merged: Map<String, Value> = old.into_iter().chain(patch).collect();
        if let Some(scope) = prompt_scope.as_deref() {
            merged.insert(SCOPE_KEY.to_owned(), json!(scope));
        }
        Value::Object(merged)
    });
    let sql = format!(
        "UPDATE {} SET \"updatedAt\"=now(),\"authorId\"=COALESCE($2,\"authorId\"),metadata=COALESCE($3,metadata) WHERE id=$1 AND ($4::text IS NULL OR metadata -> $5::text = to_jsonb($4::text)) AND ($6::boolean OR ($2::text IS NOT NULL AND \"authorId\" IS DISTINCT FROM $2) OR ($3::jsonb IS NOT NULL AND metadata IS DISTINCT FROM $3))",
        kind.table()
    );
    match sqlx::query(&sql)
        .bind(id)
        .bind(body.get("authorId").and_then(Value::as_str))
        .bind(metadata)
        .bind(prompt_scope.as_deref())
        .bind(SCOPE_KEY)
        .bind(!changed.is_empty())
        .execute(&mut *tx)
        .await
    {
        Ok(_) => (),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    if !changed.is_empty() {
        match create_version_in(
            &mut tx,
            kind,
            id,
            &config,
            Some("Auto-saved after edit"),
            Value::Array(changed),
        )
        .await
        {
            Ok(_) => (),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        }
    }
    if tx.commit().await.is_err() {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    match get_resolved(pool, kind, id, "draft", prompt_scope.as_deref()).await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        _ => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn delete_resource(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    prompt_scope: Option<&str>,
    scorer_org: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let parent_sql = format!(
        "DELETE FROM {} WHERE id=$1 AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)){}",
        kind.table(),
        if matches!(kind, Kind::Scorer) {
            " AND \"organizationId\"=$4"
        } else {
            ""
        }
    );
    let versions_sql = format!(
        "DELETE FROM {} WHERE \"{}\"=$1",
        kind.versions(),
        kind.parent_column()
    );
    let parent_delete = sqlx::query(&parent_sql)
        .bind(id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY);
    let parent_delete = if matches!(kind, Kind::Scorer) {
        parent_delete.bind(scorer_org)
    } else {
        parent_delete
    };
    match parent_delete.execute(&mut *tx).await
    {
        Ok(result) if result.rows_affected() == 0 && prompt_scope.is_some() => {
            return prompt_not_found(headers);
        }
        Ok(result) if result.rows_affected() == 0 => {
            return error(
                StatusCode::NOT_FOUND,
                format!("Stored {} with id {id} not found", kind.noun()),
                headers,
            );
        }
        Ok(_) => (),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    if sqlx::query(&versions_sql)
        .bind(id)
        .execute(&mut *tx)
        .await
        .is_err()
        || tx.commit().await.is_err()
    {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"message":format!("{} {id} deleted successfully", kind.noun())}),
        headers,
    )
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(readiness): Extension<std::sync::Arc<Readiness>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let kind = if path == Kind::Prompt.root() || path.starts_with("/api/stored/prompt-blocks/") {
        Kind::Prompt
    } else if path == Kind::Scorer.root() || path.starts_with("/api/stored/scorers/") {
        Kind::Scorer
    } else {
        return super::factory_route_registry::not_found(request.headers());
    };
    if !path.starts_with(kind.root()) {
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
    let prompt_scope = prompt_scope_for(kind, request.extensions());
    if !matches!(request.method(), &Method::GET | &Method::HEAD)
        && ensure_tables(&storage.pool, &readiness).await.is_err()
    {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            &headers,
        );
    }
    let method = request.method().clone();
    let query = request.uri().query().map(str::to_owned);
    let path_tail = path.strip_prefix(kind.root()).unwrap_or_default();
    if path_tail.is_empty() {
        return match method {
            Method::GET => {
                collection(
                    &storage.pool,
                    kind,
                    query,
                    prompt_scope.as_deref(),
                    &headers,
                )
                .await
            }
            Method::POST => create(&storage.pool, kind, request, &headers).await,
            _ => error(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                &headers,
            ),
        };
    }
    let segments = path_tail
        .trim_start_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    let Some(id) = segments.first().copied().filter(|value| !value.is_empty()) else {
        return error(StatusCode::NOT_FOUND, "Not Found", &headers);
    };
    if segments.len() == 1 {
        return match method {
            Method::GET => {
                let status = query_param(query.as_deref(), "status").unwrap_or("published");
                if let Some(response) = invalid_status(Some(status), &headers) {
                    return response;
                }
                match get_resolved(&storage.pool, kind, id, status, prompt_scope.as_deref()).await {
                    Ok(Some(value)) => native_json(StatusCode::OK, value, &headers),
                    Ok(None) => error(
                        StatusCode::NOT_FOUND,
                        format!(
                            "Stored {} with id {id} not found",
                            if matches!(kind, Kind::Prompt) {
                                "prompt block"
                            } else {
                                "scorer definition"
                            }
                        ),
                        &headers,
                    ),
                    Err(_) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                        &headers,
                    ),
                }
            }
            Method::PATCH => update(&storage.pool, kind, id, request, &headers).await,
            Method::DELETE => {
                let prompt_scope =
                    matches!(kind, Kind::Prompt).then(|| scope(request.extensions()));
                let scorer_org = match kind {
                    Kind::Prompt => None,
                    Kind::Scorer => match resolve_request_auth(&request) {
                        Ok(auth) => Some(auth.org_id),
                        Err(_) => {
                            return error(StatusCode::UNAUTHORIZED, "unauthorized", &headers);
                        }
                    },
                };
                delete_resource(
                    &storage.pool,
                    kind,
                    id,
                    prompt_scope,
                    scorer_org.as_deref(),
                    &headers,
                )
                .await
            }
            _ => error(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                &headers,
            ),
        };
    }
    if segments.get(1) != Some(&"versions") {
        return super::factory_route_registry::not_found(request.headers());
    }
    // Route query schemas are validated before the upstream handler loads the
    // parent resource. Keep that ordering for compare requests so missing
    // `from`/`to` remains a 400 even when the resource ID is unknown.
    if method == Method::GET && segments.get(2) == Some(&"compare") {
        if let Some(body) = compare_query_validation(request.uri().query()) {
            return native_json(StatusCode::BAD_REQUEST, body, &headers);
        }
    }
    let scorer_org = if matches!(kind, Kind::Scorer) {
        match resolve_request_auth(&request) {
            Ok(auth) => Some(auth.org_id),
            Err(_) => return error(StatusCode::UNAUTHORIZED, "unauthorized", &headers),
        }
    } else {
        None
    };
    let parent_sql = match kind {
        Kind::Prompt => format!(
            "SELECT COALESCE(metadata -> $3::text = to_jsonb($2::text), false) FROM {} WHERE id=$1",
            kind.table()
        ),
        Kind::Scorer => format!(
            "SELECT \"organizationId\"=$2 FROM {} WHERE id=$1",
            kind.table()
        ),
    };
    let parent_exists = match kind {
        Kind::Prompt => sqlx::query_scalar::<_, bool>(&parent_sql)
            .bind(id)
            .bind(prompt_scope.as_deref().unwrap_or("local"))
            .bind(SCOPE_KEY)
            .fetch_optional(&storage.pool)
            .await,
        Kind::Scorer => sqlx::query_scalar::<_, bool>(&parent_sql)
            .bind(id)
            .bind(scorer_org.as_deref())
            .fetch_optional(&storage.pool)
            .await,
    };
    match parent_exists
    {
        Ok(Some(true)) => (),
        Ok(Some(false)) => {
            return if prompt_scope.is_some() {
                prompt_not_found(&headers)
            } else {
                error(
                    StatusCode::NOT_FOUND,
                    format!("{} with id {id} not found", kind.noun()),
                    &headers,
                )
            };
        }
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                format!("{} with id {id} not found", kind.noun()),
                &headers,
            );
        }
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                &headers,
            );
        }
    }
    let tail = if segments.len() == 2 {
        &segments[2..]
    } else {
        &segments[1..]
    };
    version_routes::versions(
        &storage.pool,
        kind,
        id,
        tail,
        method,
        request,
        &headers,
        prompt_scope.as_deref(),
        scorer_org.as_deref(),
    )
    .await
}

pub(super) fn compare_query_validation(query: Option<&str>) -> Option<Value> {
    let missing = [
        ("from", query_param(query, "from")),
        ("to", query_param(query, "to")),
    ];
    let issues = missing
        .into_iter()
        .filter(|(_, value)| value.is_none())
        .map(|(field, _)| {
            json!({
                "field":field,
                "message":"Invalid input: expected string, received undefined"
            })
        })
        .collect::<Vec<_>>();
    (!issues.is_empty()).then(|| json!({"error":"Invalid query parameters","issues":issues}))
}

#[cfg(test)]
#[path = "factory-scarlett-api-stored-resources-tests.rs"]
mod stored_resource_tests;

#[cfg(test)]
mod compare_query_tests {
    use super::compare_query_validation;
    use serde_json::json;

    #[test]
    fn validates_required_compare_query_parameters() {
        let from_issue = json!({
            "field":"from",
            "message":"Invalid input: expected string, received undefined"
        });
        let to_issue = json!({
            "field":"to",
            "message":"Invalid input: expected string, received undefined"
        });

        assert_eq!(
            compare_query_validation(None),
            Some(
                json!({"error":"Invalid query parameters","issues":[from_issue.clone(),to_issue.clone()]})
            )
        );
        assert_eq!(
            compare_query_validation(Some("from=1")),
            Some(json!({"error":"Invalid query parameters","issues":[to_issue.clone()]}))
        );
        assert_eq!(
            compare_query_validation(Some("to=2")),
            Some(json!({"error":"Invalid query parameters","issues":[from_issue]}))
        );
        assert_eq!(compare_query_validation(Some("from=1&to=2")), None);
    }
}
