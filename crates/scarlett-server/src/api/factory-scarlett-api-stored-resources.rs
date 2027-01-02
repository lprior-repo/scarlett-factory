use axum::{
    extract::{Extension, Request},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::factory_scarlett_api_stored_extra::normalize_date_time;
use super::{ProjectReads, local_mutation_request, native_json};
#[path = "factory-scarlett-api-stored-resources-versions.rs"]
mod version_routes;

use super::factory_request_auth::resolve_request_auth;
use super::factory_scarlett_api_responses::compose::{SCOPE_KEY, scope};
use super::factory_scarlett_api_stored_agents::{invalid_body, read_body};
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

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    super::factory_scarlett_api_stored_agents::ensure_schema(pool).await?;
    super::factory_scarlett_api_stored_extra::ensure_schema(pool).await?;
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
    let mut version = value.clone();
    normalize_date_time(&mut version, "createdAt", "createdAtZ");
    super::factory_scarlett_api_stored_extra::response_version_fields(
        version,
        kind.fields(),
        Some("description"),
    )
}

fn valid_change_message(body: &Value) -> bool {
    body.as_object().is_some_and(|object| {
        object.keys().all(|key| key == "changeMessage")
            && object.get("changeMessage").is_none_or(|message| {
                message
                    .as_str()
                    .is_some_and(|message| message.chars().count() <= 500)
            })
    })
}

fn valid_config_body(kind: Kind, body: &Value, create: bool) -> bool {
    let Some(object) = body.as_object() else {
        return false;
    };
    let allowed = kind
        .fields()
        .iter()
        .copied()
        .chain(["authorId", "metadata"])
        .chain(create.then_some("id"))
        .collect::<Vec<_>>();
    object.keys().all(|key| allowed.contains(&key.as_str()))
        && (!matches!(kind, Kind::Prompt) || valid_prompt_fields(body))
        && (!create
            || kind
                .required_config()
                .iter()
                .all(|field| body.get(*field).is_some_and(Value::is_string)))
        && object.iter().all(|(field, value)| match field.as_str() {
            "id" | "authorId" | "name" | "description" | "content" | "type" | "instructions" => {
                value.is_string()
            }
            "metadata"
            | "rules"
            | "requestContextSchema"
            | "scoreRange"
            | "presetConfig"
            | "defaultSampling" => value.is_object(),
            "model" => value.is_object(),
            _ => true,
        })
        && (!matches!(kind, Kind::Scorer) || valid_scorer_fields(body))
}

fn valid_prompt_fields(body: &Value) -> bool {
    body.as_object().is_some_and(|object| {
        object.iter().all(|(field, value)| match field.as_str() {
            "rules" => value.as_object().is_some_and(|rules| {
                rules
                    .keys()
                    .all(|key| matches!(key.as_str(), "operator" | "conditions"))
                    && rules.get("operator").is_some_and(valid_rule_operator)
                    && rules.get("conditions").is_some_and(|conditions| {
                        conditions.as_array().is_some_and(|conditions| {
                            conditions
                                .iter()
                                .all(|condition| valid_rule_condition(condition, 0))
                        })
                    })
            }),
            "requestContextSchema" => value.is_object(),
            _ => true,
        })
    })
}

fn valid_rule_operator(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|operator| matches!(operator, "AND" | "OR"))
}

fn valid_rule_condition(value: &Value, depth: u8) -> bool {
    let Some(condition) = value.as_object() else {
        return false;
    };
    if condition.contains_key("field") {
        return condition
            .keys()
            .all(|key| matches!(key.as_str(), "field" | "operator" | "value"))
            && condition.len() >= 2
            && condition.get("field").is_some_and(Value::is_string)
            && condition
                .get("operator")
                .and_then(Value::as_str)
                .is_some_and(|operator| {
                    matches!(
                        operator,
                        "equals"
                            | "not_equals"
                            | "contains"
                            | "not_contains"
                            | "greater_than"
                            | "less_than"
                            | "greater_than_or_equal"
                            | "less_than_or_equal"
                            | "in"
                            | "not_in"
                            | "exists"
                            | "not_exists"
                    )
                });
    }
    if depth >= 2
        || condition
            .keys()
            .any(|key| !matches!(key.as_str(), "operator" | "conditions"))
        || !condition.get("operator").is_some_and(valid_rule_operator)
    {
        return false;
    }
    condition.get("conditions").is_some_and(|conditions| {
        conditions.as_array().is_some_and(|conditions| {
            conditions
                .iter()
                .all(|condition| valid_rule_condition(condition, depth + 1))
        })
    })
}

fn valid_scorer_fields(body: &Value) -> bool {
    let Some(object) = body.as_object() else {
        return false;
    };
    object.iter().all(|(field, value)| match field.as_str() {
        "type" => value.as_str().is_some_and(|value| {
            matches!(
                value,
                "llm-judge"
                    | "answer-relevancy"
                    | "answer-similarity"
                    | "bias"
                    | "context-precision"
                    | "context-relevance"
                    | "faithfulness"
                    | "hallucination"
                    | "noise-sensitivity"
                    | "prompt-alignment"
                    | "tool-call-accuracy"
                    | "toxicity"
            )
        }),
        "model" => {
            value.is_null()
                || value.as_object().is_some_and(|model| {
                    model.get("provider").is_some_and(Value::is_string)
                        && model.get("name").is_some_and(Value::is_string)
                })
        }
        "scoreRange" => value.as_object().is_some_and(|range| {
            range
                .keys()
                .all(|key| matches!(key.as_str(), "min" | "max"))
                && range.values().all(Value::is_number)
        }),
        "defaultSampling" => value.as_object().is_some_and(|sampling| {
            match sampling.get("type").and_then(Value::as_str) {
                Some("none") => sampling.len() == 1,
                Some("ratio") => {
                    sampling.len() == 2
                        && sampling
                            .get("rate")
                            .and_then(Value::as_f64)
                            .is_some_and(|rate| (0.0..=1.0).contains(&rate))
                }
                _ => false,
            }
        }),
        _ => true,
    })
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

        if record.get("metadata").is_some_and(Value::is_null) {
            record.remove("metadata");
        }
        record.remove("createdAtZ");
        record.remove("updatedAtZ");
        record.remove("requestContextSchema");
        for field in ["authorId", "metadata", "description"] {
            if record.get(field).is_some_and(Value::is_null) {
                record.remove(field);
            }
        }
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
        "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC LIMIT 1",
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
        "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS version FROM {} v WHERE v.id=$1 AND v.\"{}\"=$2 AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $4::text = to_jsonb($3::text)))",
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
        (
            "CASE WHEN latest.id IS NULL THEN NULL ELSE to_jsonb(latest)||jsonb_build_object('createdAtZ',latest.\"createdAtZ\") END",
            String::new(),
        )
    } else {
        (
            "CASE WHEN active.id IS NULL THEN to_jsonb(latest)||jsonb_build_object('createdAtZ',latest.\"createdAtZ\") ELSE to_jsonb(active)||jsonb_build_object('createdAtZ',active.\"createdAtZ\") END",
            format!(
                r#"LEFT JOIN {versions} active ON active.id=p."activeVersionId" AND active."{parent}"=p.id"#
            ),
        )
    };
    let parent_projection = if matches!(kind, Kind::Scorer) {
        "to_jsonb(p) - 'organizationId' - 'projectId'"
    } else {
        "to_jsonb(p)"
    };
    format!(
        r#"SELECT {parent_projection}||jsonb_build_object('createdAtZ',p."createdAtZ",'updatedAtZ',p."updatedAtZ") AS parent,
                  {selection} AS version,latest.id AS latest_id
           FROM {table} p {active}
           LEFT JOIN LATERAL (SELECT * FROM {versions} v WHERE v."{parent}"=p.id
                              ORDER BY v."versionNumber" DESC LIMIT 1) latest ON TRUE"#
    )
}

fn resolved_row(kind: Kind, row: sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let mut parent: Value = row.try_get("parent")?;
    let version: Option<Value> = row.try_get("version")?;
    let latest_id: Option<&str> = row.try_get("latest_id")?;
    normalize_date_time(&mut parent, "createdAt", "createdAtZ");
    normalize_date_time(&mut parent, "updatedAt", "updatedAtZ");
    let active_id = parent.get("activeVersionId").and_then(Value::as_str);
    let has_draft = latest_id.is_some_and(|id| Some(id) != active_id);
    if let Some(version) = version {
        let mut version = version;
        normalize_date_time(&mut version, "createdAt", "createdAtZ");
        merge_resolved(kind, &mut parent, &version, has_draft);
        if let (Some(record), Some(version_id)) = (parent.as_object_mut(), version.get("id")) {
            record.insert("resolvedVersionId".to_owned(), version_id.clone());
        }
    } else if let Some(record) = parent.as_object_mut() {
        record.remove("createdAtZ");
        record.remove("updatedAtZ");
        for field in ["activeVersionId", "authorId", "metadata"] {
            if record.get(field).is_some_and(Value::is_null) {
                record.remove(field);
            }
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
        "\"createdAtZ\"".to_owned(),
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
    values.extend([
        "$3::jsonb".to_owned(),
        "$4".to_owned(),
        "now()".to_owned(),
        "now()".to_owned(),
    ]);
    let sql = format!(
        "INSERT INTO {} ({}) SELECT {} RETURNING to_jsonb({}.*)||jsonb_build_object('createdAtZ',\"createdAtZ\")",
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

#[allow(clippy::too_many_arguments)]
async fn list_versions(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    prompt_scope: Option<&str>,
    per_page: i64,
    offset: i64,
    order_by: &str,
    direction: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let order_column = match order_by {
        "versionNumber" => "versionNumber",
        "createdAt" => "createdAtZ",
        _ => "versionNumber",
    };
    let sql = format!(
        "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"{}\" {},v.id ASC LIMIT $4 OFFSET $5",
        kind.versions(),
        kind.parent_column(),
        kind.table(),
        kind.parent_column(),
        order_column,
        direction
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .bind(per_page)
        .bind(offset)
        .fetch_all(pool)
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|row| response_config(kind, &row.get("version")))
                .collect()
        })
}

async fn count_versions(
    pool: &PgPool,
    kind: Kind,
    id: &str,
    prompt_scope: Option<&str>,
) -> Result<i64, sqlx::Error> {
    let sql = format!(
        "SELECT COUNT(*) FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text)))",
        kind.versions(),
        kind.parent_column(),
        kind.table(),
        kind.parent_column()
    );
    sqlx::query_scalar(&sql)
        .bind(id)
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .fetch_one(pool)
        .await
}

fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
}

fn query_json(query: Option<&str>, name: &str) -> Result<Option<Value>, ()> {
    let mut result = None;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key == name {
            if result.is_some() {
                return Err(());
            }
            let parsed: Value = serde_json::from_str(&value).map_err(|_| ())?;
            if !parsed.is_object() {
                return Err(());
            }
            result = Some(parsed);
        }
    }
    Ok(result)
}

fn version_order(query: Option<&str>) -> Result<(&'static str, &'static str), ()> {
    parse_order(
        query,
        &["versionNumber", "createdAt"],
        ("versionNumber", "DESC"),
    )
}

fn resource_order(query: Option<&str>) -> Result<(&'static str, &'static str), ()> {
    parse_order(query, &["createdAt", "updatedAt"], ("createdAt", "DESC"))
}

fn parse_order(
    query: Option<&str>,
    fields: &[&'static str],
    default: (&'static str, &'static str),
) -> Result<(&'static str, &'static str), ()> {
    let mut json_value = None;
    let mut bracket_field = None;
    let mut bracket_direction = None;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "orderBy" => {
                if json_value.is_some() {
                    return Err(());
                }
                let parsed: Value = serde_json::from_str(&value).map_err(|_| ())?;
                if !parsed.is_object() {
                    return Err(());
                }
                json_value = Some(parsed);
            }
            "orderBy[field]" => {
                if bracket_field.replace(value.into_owned()).is_some() {
                    return Err(());
                }
            }
            "orderBy[direction]" => {
                if bracket_direction.replace(value.into_owned()).is_some() {
                    return Err(());
                }
            }
            _ if key.starts_with("orderBy[") => return Err(()),
            _ => (),
        }
    }
    if json_value.is_some() && (bracket_field.is_some() || bracket_direction.is_some()) {
        return Err(());
    }
    let value = json_value;
    let object = value.as_ref().and_then(Value::as_object);
    if object.is_some_and(|object| {
        object
            .keys()
            .any(|key| !matches!(key.as_str(), "field" | "direction"))
    }) {
        return Err(());
    }
    let field_value = bracket_field.as_deref().or_else(|| {
        object
            .and_then(|object| object.get("field"))
            .and_then(Value::as_str)
    });
    let direction_value = bracket_direction.as_deref().or_else(|| {
        object
            .and_then(|object| object.get("direction"))
            .and_then(Value::as_str)
    });
    if object.is_some_and(|object| {
        object.get("field").is_some_and(|value| !value.is_string())
            || object
                .get("direction")
                .is_some_and(|value| !value.is_string())
    }) {
        return Err(());
    }
    let field = field_value.unwrap_or(default.0);
    let direction = direction_value.unwrap_or(default.1);
    if !fields.contains(&field) {
        return Err(());
    }
    let field = fields
        .iter()
        .copied()
        .find(|valid| *valid == field)
        .ok_or(())?;
    let direction = match direction {
        "ASC" => "ASC",
        "DESC" => "DESC",
        _ => return Err(()),
    };
    Ok((field, direction))
}

fn page_metadata(total: usize, page: usize, per_page: usize, has_more: bool) -> Value {
    json!({"total":total,"page":page,"perPage":per_page,"hasMore":has_more})
}

fn invalid_page_params(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Invalid numeric pagination parameters"}]}),
        headers,
    )
}

async fn collection(
    pool: &PgPool,
    kind: Kind,
    query: Option<String>,
    prompt_scope: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let status_values =
        url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
            .filter_map(|(key, value)| (key == "status").then(|| value.into_owned()))
            .collect::<Vec<_>>();
    if status_values.len() > 1 {
        return invalid_page_params(headers);
    }
    let status = status_values
        .into_iter()
        .next()
        .or_else(|| kind.list_default_status().map(str::to_owned));
    if let Some(response) = invalid_status(status.as_deref(), headers) {
        return response;
    }
    let (page, per_page) =
        match super::factory_scarlett_api_stored_extra::parse_page_params(query.as_deref(), 100) {
            Ok((page, per_page)) if per_page <= 1000 => (page, per_page),
            _ => return invalid_page_params(headers),
        };
    let author_id = query_param(query.as_deref(), "authorId");
    let metadata = match query_json(query.as_deref(), "metadata") {
        Ok(metadata) => metadata,
        Err(()) => return invalid_page_params(headers),
    };
    if query_param(query.as_deref(), "orderBy[field]").is_some()
        || query_param(query.as_deref(), "orderBy[direction]").is_some()
    {
        return invalid_page_params(headers);
    }
    let (order, direction) = match resource_order(query.as_deref()) {
        Ok(order) => order,
        Err(()) => return invalid_page_params(headers),
    };
    let count_sql = format!(
        "SELECT COUNT(*) FROM {} p WHERE ($1::text IS NULL OR p.status=$1) AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text)) AND ($4::text IS NULL OR p.\"authorId\"=$4) AND ($5::jsonb IS NULL OR p.metadata @> $5)",
        kind.table()
    );
    let count = sqlx::query_scalar::<_, i64>(&count_sql)
        .bind(status.as_deref())
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .bind(author_id.as_deref())
        .bind(metadata.as_ref())
        .fetch_one(pool)
        .await;
    let total = match count {
        Ok(total) => total as usize,
        Err(cause) => {
            tracing::error!("Stored-resource list count failed: {cause}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let Some(offset) = page.checked_mul(per_page) else {
        return invalid_page_params(headers);
    };
    let sql = format!(
        "{} WHERE ($1::text IS NULL OR p.status=$1) AND ($2::text IS NULL OR p.metadata -> $3::text = to_jsonb($2::text)) AND ($4::text IS NULL OR p.\"authorId\"=$4) AND ($5::jsonb IS NULL OR p.metadata @> $5) ORDER BY p.\"{}\" {},p.id ASC LIMIT {} OFFSET {}",
        resolved_select(kind, status.as_deref() == Some("draft")),
        order,
        direction,
        per_page,
        offset
    );
    let rows = sqlx::query(&sql)
        .bind(status.as_deref())
        .bind(prompt_scope)
        .bind(SCOPE_KEY)
        .bind(author_id.as_deref())
        .bind(metadata.as_ref())
        .fetch_all(pool)
        .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(cause) => {
            tracing::error!("Stored-resource list query failed: {cause}");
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
    if !valid_config_body(kind, &body, true) {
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
            r#"INSERT INTO scarlett_scorer_definitions (id,status,"authorId",metadata,"organizationId","createdAt","updatedAt","createdAtZ","updatedAtZ") VALUES ($1,'draft',$2,$3,$4,now(),now(),now(),now()) ON CONFLICT (id) DO NOTHING"#,
            Some(auth.org_id.as_str()),
        ),
        None => (
            r#"INSERT INTO scarlett_prompt_blocks (id,status,"authorId",metadata,"createdAt","updatedAt","createdAtZ","updatedAtZ") VALUES ($1,'draft',$2,$3,now(),now(),now(),now()) ON CONFLICT (id) DO NOTHING"#,
            None,
        ),
    };
    let scoped = prompt_scope
        .as_deref()
        .map(|scope| scoped_metadata(body.get("metadata"), scope));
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
    let insert = sqlx::query(sql)
        .bind(&id)
        .bind(body.get("authorId").and_then(Value::as_str))
        .bind(scoped.as_ref().or_else(|| body.get("metadata")));
    let insert = match org {
        Some(org) => insert.bind(org),
        None => insert,
    };
    match insert.execute(&mut *tx).await {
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
    if create_version_in(&mut tx, kind, &id, &body, Some("Initial version"), changed)
        .await
        .is_err()
    {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    if tx.commit().await.is_err() {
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
    prompt_scope: Option<&str>,
    scorer_org: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let prompt_scope = prompt_scope.map(str::to_owned);
    let scorer_org = scorer_org.map(str::to_owned);
    let body = match read_body(request, headers).await {
        Ok(body) if valid_config_body(kind, &body, false) => body,
        Ok(_) => return invalid_body(headers),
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
            "SELECT id FROM {} WHERE id=$1 AND ($2::text IS NULL OR metadata -> $3::text = to_jsonb($2::text)) FOR UPDATE",
            kind.table()
        ),
        Kind::Scorer => format!(
            "SELECT id FROM {} WHERE id=$1 AND \"organizationId\"=$2 FOR UPDATE",
            kind.table()
        ),
    };
    let parent_exists = match kind {
        Kind::Prompt => {
            sqlx::query(&parent_sql)
                .bind(id)
                .bind(prompt_scope.as_deref())
                .bind(SCOPE_KEY)
                .fetch_optional(&mut *tx)
                .await
        }
        Kind::Scorer => {
            sqlx::query(&parent_sql)
                .bind(id)
                .bind(scorer_org.as_deref())
                .fetch_optional(&mut *tx)
                .await
        }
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
        "SELECT to_jsonb(v)||jsonb_build_object('createdAtZ',v.\"createdAtZ\") AS version FROM {} v WHERE v.\"{}\"=$1 AND ($2::text IS NULL OR EXISTS (SELECT 1 FROM {} p WHERE p.id=v.\"{}\" AND p.metadata -> $3::text = to_jsonb($2::text))) ORDER BY v.\"versionNumber\" DESC LIMIT 1",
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
    if !valid_config_body(kind, &body, false) {
        return invalid_body(headers);
    }
    let patch = body.as_object();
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
        "UPDATE {} SET \"updatedAt\"=now(),\"updatedAtZ\"=now(),\"authorId\"=COALESCE($2,\"authorId\"),metadata=COALESCE($3,metadata) WHERE id=$1 AND ($4::text IS NULL OR metadata -> $5::text = to_jsonb($4::text)) AND ($6::boolean OR ($2::text IS NOT NULL AND \"authorId\" IS DISTINCT FROM $2) OR ($3::jsonb IS NOT NULL AND metadata IS DISTINCT FROM $3))",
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
    match parent_delete.execute(&mut *tx).await {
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
    let Some(segments) = decode_path_segments(path_tail) else {
        return error(StatusCode::NOT_FOUND, "Not Found", &headers);
    };
    let segments = segments.iter().map(String::as_str).collect::<Vec<_>>();
    let Some(id) = segments.first().copied().filter(|value| !value.is_empty()) else {
        return error(StatusCode::NOT_FOUND, "Not Found", &headers);
    };
    if segments.len() == 1 {
        return match method {
            Method::GET => {
                let status = query_param(query.as_deref(), "status")
                    .unwrap_or_else(|| "published".to_owned());
                if let Some(response) = invalid_status(Some(&status), &headers) {
                    return response;
                }
                match get_resolved(&storage.pool, kind, id, &status, prompt_scope.as_deref()).await
                {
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
            Method::PATCH => {
                let scorer_org = if matches!(kind, Kind::Scorer) {
                    match resolve_request_auth(&request) {
                        Ok(auth) => Some(auth.org_id),
                        Err(_) => return error(StatusCode::UNAUTHORIZED, "unauthorized", &headers),
                    }
                } else {
                    None
                };
                update(
                    &storage.pool,
                    kind,
                    id,
                    request,
                    prompt_scope.as_deref(),
                    scorer_org.as_deref(),
                    &headers,
                )
                .await
            }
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
    if method == Method::GET
        && segments.get(2) == Some(&"compare")
        && let Some(body) = compare_query_validation(request.uri().query())
    {
        return native_json(StatusCode::BAD_REQUEST, body, &headers);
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
        Kind::Prompt => {
            sqlx::query_scalar::<_, bool>(&parent_sql)
                .bind(id)
                .bind(prompt_scope.as_deref().unwrap_or("local"))
                .bind(SCOPE_KEY)
                .fetch_optional(&storage.pool)
                .await
        }
        Kind::Scorer => {
            sqlx::query_scalar::<_, bool>(&parent_sql)
                .bind(id)
                .bind(scorer_org.as_deref())
                .fetch_optional(&storage.pool)
                .await
        }
    };
    match parent_exists {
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

fn decode_path_segments(path_tail: &str) -> Option<Vec<String>> {
    path_tail
        .trim_start_matches('/')
        .split('/')
        .map(|segment| {
            crate::factory_spa::percent_decode(segment).map(|segment| segment.into_owned())
        })
        .collect()
}

pub(super) fn compare_query_validation(query: Option<&str>) -> Option<Value> {
    let issues = [
        ("from", query_param(query, "from")),
        ("to", query_param(query, "to")),
    ]
    .into_iter()
    .filter(|(_, value)| value.is_none())
    .map(|(field, _)| {
        json!({
            "field": field,
            "message": "Invalid input: expected string, received undefined"
        })
    })
    .collect::<Vec<_>>();
    (!issues.is_empty()).then(|| json!({"error":"Invalid query parameters","issues":issues}))
}

#[cfg(test)]
#[path = "factory-scarlett-api-stored-resources-tests.rs"]
mod stored_resource_tests;

#[cfg(test)]
mod order_query_tests {
    use super::{parse_order, resource_order, version_order};

    #[test]
    fn accepts_bracketed_order_and_preserves_json_order() {
        assert_eq!(
            resource_order(Some(
                "orderBy%5Bfield%5D=updatedAt&orderBy%5Bdirection%5D=ASC"
            )),
            Ok(("updatedAt", "ASC"))
        );
        assert_eq!(
            resource_order(Some("orderBy%5Bdirection%5D=ASC")),
            Ok(("createdAt", "ASC"))
        );
        assert_eq!(
            version_order(Some(
                "orderBy=%7B%22field%22%3A%22createdAt%22%2C%22direction%22%3A%22ASC%22%7D"
            )),
            Ok(("createdAt", "ASC"))
        );
        assert_eq!(resource_order(None), Ok(("createdAt", "DESC")));
    }

    #[test]
    fn rejects_duplicate_malformed_and_conflicting_order_fields() {
        assert!(
            resource_order(Some(
                "orderBy%5Bfield%5D=createdAt&orderBy%5Bfield%5D=updatedAt"
            ))
            .is_err()
        );
        assert!(
            resource_order(Some(
                "orderBy%5Bdirection%5D=ASC&orderBy%5Bdirection%5D=DESC"
            ))
            .is_err()
        );
        assert!(
            resource_order(Some(
                "orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=sideways"
            ))
            .is_err()
        );
        assert!(
            resource_order(Some(
                "orderBy%5Bfield%5D=createdAt&orderBy=%7B%22field%22%3A%22updatedAt%22%7D"
            ))
            .is_err()
        );
        assert!(
            parse_order(
                Some("orderBy=%7B%22field%22%3A1%7D"),
                &["createdAt", "updatedAt"],
                ("createdAt", "DESC")
            )
            .is_err()
        );
        assert!(resource_order(Some("orderBy%5Bunknown%5D=x")).is_err());
    }
}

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
