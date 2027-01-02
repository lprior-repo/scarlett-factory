use super::*;
use axum::{Extension, extract::State, http::Method, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, types::Json};
use std::collections::{HashMap, HashSet};

#[path = "datasets-analysis.rs"]
mod analysis;
#[path = "datasets-experiments.rs"]
mod experiments;
#[path = "datasets-idempotency.rs"]
mod idempotency;
#[path = "datasets-item-schemas.rs"]
mod item_schemas;
#[path = "datasets-item-writes.rs"]
mod item_writes;
#[path = "datasets-items.rs"]
mod items;
#[path = "datasets-managed.rs"]
pub(crate) mod managed;
#[path = "datasets-records.rs"]
mod records;
#[path = "datasets-structured.rs"]
mod structured;
#[path = "datasets-targeted-scoring.rs"]
pub(super) mod targeted_scoring;
use crate::units::contract::agent_api::stored_scope::StoredScope;
use analysis::*;
use experiments::*;
use item_writes::{add_item, batch_add_items};
use items::*;
use records::*;

const BODY_LIMIT: usize = 4_718_592;
const DATASET_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_datasets (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, metadata JSONB, \"inputSchema\" JSONB, \"groundTruthSchema\" JSONB, \"requestContextSchema\" JSONB, tags JSONB, \"targetType\" TEXT, \"targetIds\" JSONB, \"scorerIds\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"candidateKey\" TEXT, \"candidateId\" TEXT, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL)";
const ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_dataset_items (id TEXT NOT NULL, \"datasetId\" TEXT NOT NULL, \"datasetVersion\" INTEGER NOT NULL, \"externalId\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"validTo\" INTEGER, \"isDeleted\" BOOLEAN NOT NULL DEFAULT FALSE, input JSONB NOT NULL, \"groundTruth\" JSONB, \"requestContext\" JSONB, metadata JSONB, source JSONB, \"expectedTrajectory\" JSONB, \"toolMocks\" JSONB, \"unmockedToolPolicy\" TEXT, \"scorerIds\" JSONB, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL, PRIMARY KEY (id, \"datasetVersion\"))";
const ITEMS_IDENTITY_INDEX_DDL: &str = "CREATE INDEX IF NOT EXISTS scarlett_dataset_items_identity_idx ON scarlett_dataset_items(\"datasetId\", \"externalId\")";
const VERSIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_dataset_versions (id TEXT PRIMARY KEY, \"datasetId\" TEXT NOT NULL, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"createdAtZ\" TIMESTAMP)";
const EXPERIMENTS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_experiments (id TEXT PRIMARY KEY, name TEXT, description TEXT, metadata JSONB, provenance JSONB, \"runnerAttestation\" JSONB, \"experimentSetId\" TEXT, \"comparisonId\" TEXT, \"variantId\" TEXT, \"trialIndex\" INTEGER, \"datasetId\" TEXT, \"datasetVersion\" INTEGER, \"targetType\" TEXT, \"targetId\" TEXT, \"scorerIds\" JSONB, \"scorerVersions\" JSONB, status TEXT NOT NULL, \"totalItems\" INTEGER NOT NULL, \"succeededCount\" INTEGER NOT NULL, \"failedCount\" INTEGER NOT NULL, \"skippedCount\" INTEGER NOT NULL DEFAULT 0, \"startedAt\" TIMESTAMP, \"completedAt\" TIMESTAMP, \"startedAtZ\" TIMESTAMPTZ, \"completedAtZ\" TIMESTAMPTZ, \"agentVersion\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP, \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMP)";
const EVAL_INDEXES: &str = include_str!("../../../../../migrations/0280-experiment-indexes.sql");
const EXPERIMENT_REQUEST_CONTEXT: &str =
    include_str!("../../../../../migrations/0488-experiment-request-context.sql");
const EXPERIMENT_RESULTS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_experiment_results (id TEXT PRIMARY KEY, \"experimentId\" TEXT NOT NULL, \"itemId\" TEXT NOT NULL, \"itemDatasetVersion\" INTEGER, input JSONB NOT NULL, output JSONB, \"groundTruth\" JSONB, metadata JSONB, error JSONB, \"startedAt\" TIMESTAMP NOT NULL, \"startedAtZ\" TIMESTAMP, \"completedAt\" TIMESTAMP NOT NULL, \"completedAtZ\" TIMESTAMP, \"retryCount\" INTEGER NOT NULL, attempt INTEGER, \"traceId\" TEXT, status TEXT, tags JSONB, comment TEXT, \"toolMockReport\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP)";

pub(crate) async fn ensure_schema(
    pool: &PgPool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    install_schema(pool).await?;
    Ok(())
}

async fn install_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    crate::fresh_schema::lock_schema_initialization(&mut transaction).await?;
    for ddl in [
        DATASET_DDL,
        ITEMS_DDL,
        ITEMS_IDENTITY_INDEX_DDL,
        VERSIONS_DDL,
        EXPERIMENTS_DDL,
        EXPERIMENT_RESULTS_DDL,
    ] {
        sqlx::query(ddl).execute(&mut *transaction).await?;
    }
    sqlx::raw_sql(EXPERIMENT_REQUEST_CONTEXT)
        .execute(&mut *transaction)
        .await?;
    sqlx::raw_sql(EVAL_INDEXES)
        .execute(&mut *transaction)
        .await?;
    targeted_scoring::install(&mut transaction).await?;
    managed::install(&mut transaction).await?;
    transaction.commit().await
}

fn json_field(value: &Value, name: &str) -> Option<String> {
    value
        .get(name)
        .filter(|field| !field.is_null())
        .and_then(|field| serde_json::to_string(field).ok())
}

fn empty_body_error(headers: &HeaderMap) -> Response {
    stored_agents::invalid_body(headers)
}

fn dataset_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Dataset not found"}),
        headers,
    )
}

async fn parse_body(request: Request) -> Result<(HeaderMap, Value), Response> {
    parse_body_with_empty_issue(
        request,
        "Invalid input: expected object, received undefined",
    )
    .await
}

async fn parse_body_with_empty_issue(
    request: Request,
    issue: &'static str,
) -> Result<(HeaderMap, Value), Response> {
    let headers = request.headers().clone();
    let bytes = axum::body::to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            )
        })?;
    if bytes.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":issue}]}),
            &headers,
        ));
    }
    let value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => {
            let error_text = error.to_string();
            let detail = if bytes.as_ref() == b"{" {
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)".to_owned()
            } else if let Some((reason, location)) = error_text.split_once(" at line ") {
                let (line, column) = location
                    .split_once(" column ")
                    .map_or(("1", "1"), |parts| parts);
                if reason == "key must be a string" {
                    let column = column.parse::<usize>().map_or(1, |column| column);
                    format!(
                        "Expected property name or '}}' in JSON at position {} (line {line} column {column})",
                        column.saturating_sub(1)
                    )
                } else {
                    format!("{reason} at line {line} column {column}")
                }
            } else {
                error_text
            };
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":detail}]}),
                &headers,
            ));
        }
    };
    Ok((headers, value))
}

fn query_value(query: &str, key: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn reject_unknown_fields(value: &Value, allowed: &[&str], headers: &HeaderMap) -> Option<Response> {
    let unknown = value
        .as_object()?
        .keys()
        .find(|key| !allowed.contains(&key.as_str()))?;
    Some(native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":unknown,"message":"Unrecognized key"}]}),
        headers,
    ))
}

async fn dataset_in_scope(
    pool: &PgPool,
    dataset_id: &str,
    scope: &StoredScope,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM scarlett_datasets
           WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3)"#,
    )
    .bind(dataset_id)
    .bind(&scope.org_id())
    .bind(&scope.project_key())
    .fetch_one(pool)
    .await
}

fn page_window(query: &str, default_per_page: i64) -> (i64, i64) {
    let number = |key| query_value(query, key).and_then(|value| value.parse::<i64>().ok());
    (
        number("page").unwrap_or(0).max(0),
        number("perPage").unwrap_or(default_per_page).max(0),
    )
}

fn has_query_key(query: &str, key: &str) -> bool {
    form_urlencoded::parse(query.as_bytes()).any(|(name, _)| name == key)
}

fn nonblank_values(query: &str, key: &str) -> Vec<String> {
    form_urlencoded::parse(query.as_bytes())
        .filter(|(name, value)| name == key && !value.is_empty())
        .map(|(_, value)| value.into_owned())
        .collect()
}

fn invalid_query(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

fn target_type_filter(query: &str, headers: &HeaderMap) -> Result<Option<String>, Response> {
    match query_value(query, "targetType") {
        Some(value)
            if ![
                "agent",
                "agent-controller",
                "workflow",
                "scorer",
                "processor",
            ]
            .contains(&value.as_str()) =>
        {
            Err(invalid_query("targetType", "Invalid option", headers))
        }
        value => Ok(value),
    }
}

fn parse_order_by(
    query: &str,
    fields: &[&'static str],
    headers: &HeaderMap,
) -> Result<Option<(&'static str, &'static str)>, Response> {
    let (field, direction) = if let Some(text) = query_value(query, "orderBy") {
        let Ok(order) = serde_json::from_str::<Value>(&text) else {
            return Err(invalid_query(
                "orderBy",
                "Invalid input: expected object, received string",
                headers,
            ));
        };
        if !order.is_object() {
            return Err(invalid_query(
                "orderBy",
                &format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(Some(&order))
                ),
                headers,
            ));
        }
        let text = |key| order.get(key).and_then(Value::as_str).map(str::to_owned);
        (text("field"), text("direction"))
    } else {
        let field = query_value(query, "orderBy[field]").or_else(|| query_value(query, "field"));
        let direction =
            query_value(query, "orderBy[direction]").or_else(|| query_value(query, "direction"));
        if field.is_none() && direction.is_none() {
            return Ok(None);
        }
        (field, direction)
    };
    let Some(column) = fields
        .iter()
        .copied()
        .find(|name| Some(*name) == field.as_deref())
    else {
        return Err(invalid_query(
            "orderBy.field",
            &format!(
                "Invalid option: expected one of \"{}\"",
                fields.join("\"|\"")
            ),
            headers,
        ));
    };
    let direction = match direction.as_deref() {
        Some("ASC") => "ASC",
        Some("DESC") => "DESC",
        _ => {
            return Err(invalid_query(
                "orderBy.direction",
                "Invalid option: expected one of \"ASC\"|\"DESC\"",
                headers,
            ));
        }
    };
    Ok(Some((column, direction)))
}

fn string_list<'a>(body: &'a Value, field: &str) -> Result<Vec<&'a str>, Value> {
    let Some(items) = body.get(field).and_then(Value::as_array) else {
        return Err(json!({
            "field":field,
            "message":format!("Invalid input: expected array, received {}", json_type_name(body.get(field)))
        }));
    };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            item.as_str().ok_or_else(|| {
                json!({
                    "field":format!("{field}.{index}"),
                    "message":format!("Invalid input: expected string, received {}", json_type_name(Some(item)))
                })
            })
        })
        .collect()
}

fn validate_pagination(query: &str, headers: &HeaderMap) -> Option<Response> {
    for key in ["page", "perPage"] {
        let Some(value) = query_value(query, key) else {
            continue;
        };
        let Ok(number) = value.parse::<i64>() else {
            return Some(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":key,"message":"Invalid input: expected number, received NaN"}]}),
                headers,
            ));
        };
        if number < 0 {
            return Some(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":key,"message":"Too small: expected number to be >=0"}]}),
                headers,
            ));
        }
    }
    None
}

fn redact_item_ownership(item: &mut Value) {
    if let Some(item) = item.as_object_mut() {
        item.remove("organizationId");
        item.remove("projectId");
    }
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let query = request
        .uri()
        .query()
        .map_or_else(String::new, str::to_owned);
    if method == Method::GET
        && (path == "/api/datasets"
            || path.ends_with("/items")
            || path.ends_with("/versions")
            || path.ends_with("/results")
            || path == "/api/experiments"
            || path.ends_with("/experiments"))
        && let Some(response) = validate_pagination(&query, request.headers())
    {
        return response;
    }
    let scope = match StoredScope::require(request.extensions(), request.headers()) {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    if path.starts_with("/api/experiments") {
        return experiments(
            &storage.pool,
            &scope,
            method,
            &path,
            &query,
            request.headers(),
        )
        .await;
    }
    let segments: Vec<&str> = path
        .trim_start_matches("/api/datasets")
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if let [id, rest @ ..] = segments.as_slice()
        && (*id != "cluster-failures" || method != Method::POST)
    {
        if !query_in_scope(&query, &scope) {
            return dataset_not_found(request.headers());
        }
        // Authorize the parent dataset against the verified StoredScope
        // before any handler parses a body or mutates state. Out-of-scope
        // and missing datasets are indistinguishable (404); authorized
        // requests keep their handlers' validation status codes.
        match dataset_in_scope(&storage.pool, id, &scope).await {
            Ok(true) => {}
            Ok(false) => return dataset_not_found(request.headers()),
            Err(error) => {
                tracing::error!(%error, "Could not check dataset ownership");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error getting dataset"}),
                    request.headers(),
                );
            }
        }
    }
    match (method, segments.as_slice()) {
        (Method::GET, []) => list_datasets(&storage.pool, request.headers(), &query, &scope).await,
        (Method::GET, [id]) => dataset(&storage.pool, request.headers(), id).await,
        (Method::POST, []) => create_dataset(&storage.pool, request, &scope).await,
        (Method::PATCH, [id]) => update_dataset(&storage.pool, request, id).await,
        (Method::DELETE, [id]) => {
            delete_dataset(&storage.pool, request.headers(), id, &scope).await
        }
        (Method::GET, [id, "items"]) => {
            dataset_items(&storage.pool, request.headers(), id, &query).await
        }
        (Method::POST, [id, "items"]) => add_item(&storage.pool, request, id, &scope).await,
        (Method::PATCH, [id, "items", item_id]) => {
            update_item(&storage.pool, request, id, item_id).await
        }
        (Method::DELETE, [id, "items", item_id, "purge"]) => {
            purge_item(&storage.pool, request.headers(), id, item_id).await
        }
        (Method::GET, [id, "experiments"]) => {
            list_experiments(&storage.pool, &scope, request.headers(), &query, Some(id)).await
        }
        (Method::GET, [dataset_id, "experiments", experiment_id]) => {
            get_dataset_experiment(
                &storage.pool,
                &scope,
                request.headers(),
                dataset_id,
                experiment_id,
            )
            .await
        }
        (Method::GET, [dataset_id, "experiments", experiment_id, "results"]) => {
            list_experiment_results(
                &storage.pool,
                &scope,
                request.headers(),
                &query,
                dataset_id,
                experiment_id,
            )
            .await
        }
        (Method::POST, [dataset_id, "compare"]) => {
            compare_experiments(&storage.pool, &scope, request, dataset_id).await
        }
        (Method::POST, [dataset_id, "generate-items"]) => {
            generate_dataset_items(&storage.pool, request, dataset_id).await
        }
        (Method::POST, ["cluster-failures"]) => cluster_failures(request).await,
        (
            Method::POST,
            [
                dataset_id,
                "experiments",
                experiment_id,
                "items",
                item_id,
                "run",
            ],
        ) => {
            targeted_run::run_experiment_item(
                &storage.pool,
                request,
                dataset_id,
                experiment_id,
                item_id,
                &scope,
            )
            .await
        }
        (Method::POST, [id, "experiments"]) => {
            create_experiment(State(original), &storage, request, id, &scope, false).await
        }
        (Method::POST, [id, "start-experiment"]) => {
            create_experiment(State(original), &storage, request, id, &scope, true).await
        }
        (Method::POST, [dataset_id, "experiments", experiment_id, "results"]) => {
            submit_result(&storage.pool, &scope, request, dataset_id, experiment_id).await
        }
        (Method::POST, [dataset_id, "experiments", experiment_id, "cancel"]) => {
            managed::cancel(&storage.pool, &scope, request.headers(), dataset_id, experiment_id).await
        }
        (Method::POST, [dataset_id, "experiments", experiment_id, "finalize"]) => {
            finalize_experiment(
                &storage.pool,
                &scope,
                request.headers(),
                dataset_id,
                experiment_id,
            )
            .await
        }
        (Method::PATCH, [dataset_id, "experiments", experiment_id]) => {
            update_experiment(&storage.pool, &scope, request, dataset_id, experiment_id).await
        }
        (Method::DELETE, [dataset_id, "experiments", experiment_id]) => {
            delete_experiment(
                &storage.pool,
                &scope,
                request.headers(),
                Some(dataset_id),
                experiment_id,
            )
            .await
        }
        (
            Method::PATCH,
            [
                dataset_id,
                "experiments",
                experiment_id,
                "results",
                result_id,
            ],
        ) => {
            update_experiment_result(
                &storage.pool,
                &scope,
                request,
                dataset_id,
                experiment_id,
                result_id,
            )
            .await
        }
        (Method::POST, [id, "items", "batch"]) => {
            batch_add_items(&storage.pool, request, id, &scope).await
        }
        (Method::DELETE, [id, "items", "batch"]) => {
            batch_delete_items(&storage.pool, request, id).await
        }
        (Method::GET, [id, "items", item_id, "history"]) => {
            item_history(&storage.pool, request.headers(), id, item_id).await
        }
        (Method::GET, [id, "items", item_id, "versions", version]) => {
            item_version(&storage.pool, request.headers(), id, item_id, version).await
        }
        (Method::GET, [id, "versions"]) => {
            list_versions(&storage.pool, request.headers(), id, &query).await
        }
        (Method::GET, [id, "items", item_id]) => {
            get_item(&storage.pool, request.headers(), id, item_id).await
        }
        (Method::DELETE, [id, "items", item_id]) => {
            delete_item(&storage.pool, request.headers(), id, item_id).await
        }
        _ => request_gate::not_found(&request),
    }
}

async fn lock_dataset(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query_scalar::<_, i32>("SELECT 1 FROM scarlett_datasets WHERE id=$1 FOR UPDATE")
            .bind(dataset_id)
            .fetch_optional(&mut **transaction)
            .await?
            .is_some(),
    )
}

async fn lock_dataset_scoped(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
    scope: &StoredScope,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM scarlett_datasets WHERE id=$1 AND \"organizationId\"=$2 AND \"projectId\"=$3 FOR UPDATE",
        )
        .bind(dataset_id)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .fetch_optional(&mut **transaction)
        .await?
        .is_some(),
    )
}

fn validation_issue(value: &Value, field: &str, expected: &str) -> Option<Value> {
    let item = value.get(field);
    let valid = match expected {
        "array" => item.is_some_and(Value::is_array),
        "number" => item.is_some_and(Value::is_number),
        "object" => item.is_some_and(Value::is_object),
        "string" => item.is_some_and(Value::is_string),
        _ => true,
    };
    (!valid).then(|| json!({
        "field":field,
        "message":format!("Invalid input: expected {expected}, received {}", json_type_name(item))
    }))
}

use scarlett_core::domain::js_text::json_type as json_type_name;

#[cfg(test)]
#[path = "datasets-tests.rs"]
mod tests;
