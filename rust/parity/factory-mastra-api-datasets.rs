use super::*;
use axum::{Extension, extract::State, http::Method, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};

#[path = "factory-mastra-api-datasets-analysis.rs"]
mod analysis;
#[path = "factory-mastra-api-datasets-experiments.rs"]
mod experiments;
#[path = "factory-mastra-api-datasets-structured.rs"]
mod structured;
#[path = "factory-mastra-api-datasets-idempotency.rs"]
mod idempotency;
use analysis::*;
use experiments::*;
use idempotency::*;

const BODY_LIMIT: usize = 4_718_592;
const DATASET_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_datasets (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, metadata JSONB, \"inputSchema\" JSONB, \"groundTruthSchema\" JSONB, \"requestContextSchema\" JSONB, tags JSONB, \"targetType\" TEXT, \"targetIds\" JSONB, \"scorerIds\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"candidateKey\" TEXT, \"candidateId\" TEXT, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL)";
const ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_dataset_items (id TEXT NOT NULL, \"datasetId\" TEXT NOT NULL, \"datasetVersion\" INTEGER NOT NULL, \"externalId\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"validTo\" INTEGER, \"isDeleted\" BOOLEAN NOT NULL DEFAULT FALSE, input JSONB NOT NULL, \"groundTruth\" JSONB, \"requestContext\" JSONB, metadata JSONB, source JSONB, \"expectedTrajectory\" JSONB, \"toolMocks\" JSONB, \"unmockedToolPolicy\" TEXT, \"scorerIds\" JSONB, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL, PRIMARY KEY (id, \"datasetVersion\"))";
const ITEMS_IDENTITY_INDEX_DDL: &str = "CREATE INDEX IF NOT EXISTS mastra_dataset_items_identity_idx ON mastra_dataset_items(\"datasetId\", \"externalId\")";
const VERSIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_dataset_versions (id TEXT PRIMARY KEY, \"datasetId\" TEXT NOT NULL, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"createdAtZ\" TIMESTAMP)";
const EXPERIMENTS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_experiments (id TEXT PRIMARY KEY, name TEXT, description TEXT, metadata JSONB, provenance JSONB, \"runnerAttestation\" JSONB, \"experimentSetId\" TEXT, \"comparisonId\" TEXT, \"variantId\" TEXT, \"trialIndex\" INTEGER, \"datasetId\" TEXT, \"datasetVersion\" INTEGER, \"targetType\" TEXT, \"targetId\" TEXT, \"scorerIds\" JSONB, \"scorerVersions\" JSONB, status TEXT NOT NULL, \"totalItems\" INTEGER NOT NULL, \"succeededCount\" INTEGER NOT NULL, \"failedCount\" INTEGER NOT NULL, \"skippedCount\" INTEGER NOT NULL DEFAULT 0, \"startedAt\" TIMESTAMP, \"completedAt\" TIMESTAMP, \"agentVersion\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP, \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMP)";
const EXPERIMENT_RESULTS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_experiment_results (id TEXT PRIMARY KEY, \"experimentId\" TEXT NOT NULL, \"itemId\" TEXT NOT NULL, \"itemDatasetVersion\" INTEGER, input JSONB NOT NULL, output JSONB, \"groundTruth\" JSONB, metadata JSONB, error JSONB, \"startedAt\" TIMESTAMP NOT NULL, \"startedAtZ\" TIMESTAMP, \"completedAt\" TIMESTAMP NOT NULL, \"completedAtZ\" TIMESTAMP, \"retryCount\" INTEGER NOT NULL, attempt INTEGER, \"traceId\" TEXT, status TEXT, tags JSONB, comment TEXT, \"toolMockReport\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP)";

async fn ready(pool: &PgPool) -> Result<(), sqlx::Error> {
    let present = sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('mastra_datasets') IS NOT NULL
            AND to_regclass('mastra_dataset_items') IS NOT NULL
            AND to_regclass('mastra_dataset_versions') IS NOT NULL
            AND to_regclass('mastra_experiments') IS NOT NULL
            AND to_regclass('mastra_experiment_results') IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    if present {
        return Ok(());
    }
    initialize_storage(pool).await
}

async fn initialize_storage(pool: &PgPool) -> Result<(), sqlx::Error> {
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
    transaction.commit().await
}

fn json_field(value: &Value, name: &str) -> Option<String> {
    value
        .get(name)
        .filter(|field| !field.is_null())
        .and_then(|field| serde_json::to_string(field).ok())
}

fn empty_body_error(headers: &HeaderMap) -> Response {
    factory_mastra_api_stored_agents::invalid_body(headers)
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

async fn list_datasets(pool: &PgPool, headers: &HeaderMap, query: &str) -> Response {
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value)
        .max(0);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(10, |value| value)
        .max(1);
    let offset = page.saturating_mul(per_page);
    let result = sqlx::query_as::<_, (Value, i64)>("SELECT COALESCE(jsonb_agg((jsonb_strip_nulls(to_jsonb(d)-'createdAtZ'-'updatedAtZ') || jsonb_build_object('organizationId',d.\"organizationId\",'projectId',d.\"projectId\",'candidateKey',d.\"candidateKey\",'candidateId',d.\"candidateId\")) ORDER BY d.\"createdAt\" DESC), '[]'::jsonb), (SELECT count(*) FROM mastra_datasets) FROM (SELECT * FROM mastra_datasets ORDER BY \"createdAt\" DESC LIMIT $1 OFFSET $2) d")
        .bind(per_page).bind(offset).fetch_one(pool).await;
    match result {
        Ok((datasets, total)) => native_json(
            StatusCode::OK,
            json!({"datasets":datasets,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing datasets"}),
            headers,
        ),
    }
}

async fn dataset(pool: &PgPool, headers: &HeaderMap, id: &str) -> Response {
    match sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_strip_nulls(to_jsonb(d)-'createdAtZ'-'updatedAtZ') || jsonb_build_object('organizationId',d.\"organizationId\",'projectId',d.\"projectId\",'candidateKey',d.\"candidateKey\",'candidateId',d.\"candidateId\") FROM mastra_datasets d WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error getting dataset"}),
            headers,
        ),
    }
}

async fn dataset_items(pool: &PgPool, headers: &HeaderMap, id: &str, query: &str) -> Response {
    if matches!(
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
            .bind(id)
            .fetch_one(pool)
            .await,
        Ok(false)
    ) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        );
    }
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value)
        .max(0);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(10, |value| value)
        .max(1);
    let offset = page.saturating_mul(per_page);
    match sqlx::query_as::<_,(Value,i64)>("SELECT COALESCE(jsonb_agg((CASE WHEN i.metadata->>'__purged'='true' THEN jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'input',i.input,'groundTruth',i.\"groundTruth\",'expectedTrajectory',i.\"expectedTrajectory\",'toolMocks',i.\"toolMocks\",'unmockedToolPolicy',i.\"unmockedToolPolicy\",'scorerIds',i.\"scorerIds\",'requestContext',i.\"requestContext\",'source',i.source) ELSE jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") END) ORDER BY i.\"createdAt\" DESC),'[]'::jsonb),(SELECT count(*) FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\") FROM (SELECT * FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\" ORDER BY \"createdAt\" DESC LIMIT $2 OFFSET $3) i").bind(id).bind(per_page).bind(offset).fetch_one(pool).await {
        Ok((items,total)) => native_json(StatusCode::OK,json!({"items":items,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR,json!({"error":"Error listing dataset items"}),headers),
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
    if ready(&storage.pool).await.is_err() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Datasets storage unavailable"}),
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
    if path.starts_with("/api/experiments") {
        return experiments(&storage.pool, method, &path, &query, request.headers()).await;
    }
    let segments: Vec<&str> = path
        .trim_start_matches("/api/datasets")
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let dataset_parent_precedes_body = matches!(
        (method.as_str(), segments.as_slice()),
        ("PATCH", [_])
            | ("POST", [_, "experiments"])
            | ("PATCH", [_, "experiments", _])
            | ("DELETE", [_, "experiments", _])
            | ("GET", [_, "experiments", _])
            | ("GET", [_, "experiments", _, "results"])
            | ("GET", [_, "items", _])
            | ("PATCH", [_, "items", _])
            | ("POST", [_, "experiments", _, "finalize"])
            | ("DELETE", [_, "items", _, "purge"])
    ) || matches!((method.as_str(), segments.as_slice()), ("DELETE", [_, "items", item]) if *item != "batch");
    if dataset_parent_precedes_body && let Some(id) = segments.first() {
        match sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)",
        )
        .bind(id)
        .fetch_one(&storage.pool)
        .await
        {
            Ok(true) => {}
            Ok(false) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Dataset not found"}),
                    request.headers(),
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Datasets storage unavailable"}),
                    request.headers(),
                );
            }
        }
    }
    match (method, segments.as_slice()) {
        (Method::GET, []) => list_datasets(&storage.pool, request.headers(), &query).await,
        (Method::GET, [id]) => dataset(&storage.pool, request.headers(), id).await,
        (Method::POST, []) => create_dataset(&storage.pool, request).await,
        (Method::PATCH, [id]) => update_dataset(&storage.pool, request, id).await,
        (Method::DELETE, [id]) => delete_dataset(&storage.pool, request.headers(), id, query_value(&query, "organizationId").as_deref(), query_value(&query, "projectId").as_deref()).await,
        (Method::GET, [id, "items"]) => {
            dataset_items(&storage.pool, request.headers(), id, &query).await
        }
        (Method::POST, [id, "items"]) => add_item(&storage.pool, request, id).await,
        (Method::PATCH, [id, "items", item_id]) => {
            update_item(&storage.pool, request, id, item_id).await
        }
        (Method::DELETE, [id, "items", item_id, "purge"]) => {
            purge_item(&storage.pool, request.headers(), id, item_id).await
        }
        (Method::GET, [id, "experiments"]) => {
            list_experiments(&storage.pool, request.headers(), &query, Some(id), 10).await
        }
        (Method::GET, [dataset_id, "experiments", experiment_id]) => {
            get_dataset_experiment(&storage.pool, request.headers(), dataset_id, experiment_id)
                .await
        }
        (Method::GET, [dataset_id, "experiments", experiment_id, "results"]) => {
            list_experiment_results(
                &storage.pool,
                request.headers(),
                &query,
                dataset_id,
                experiment_id,
            )
            .await
        }
        (Method::POST, [dataset_id, "compare"]) => {
            compare_experiments(&storage.pool, request, dataset_id).await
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
            run_experiment_item(
                State(original),
                &storage.pool,
                request,
                dataset_id,
                experiment_id,
                item_id,
            )
            .await
        }
        (Method::POST, [id, "experiments"]) => {
            create_experiment(State(original), &storage.pool, request, id).await
        }
        (Method::POST, [dataset_id, "experiments", experiment_id, "results"]) => {
            submit_result(&storage.pool, request, dataset_id, experiment_id).await
        }
        (Method::POST, [dataset_id, "experiments", experiment_id, "finalize"]) => {
            finalize_experiment(&storage.pool, request.headers(), dataset_id, experiment_id).await
        }
        (Method::PATCH, [dataset_id, "experiments", experiment_id]) => {
            update_experiment(&storage.pool, request, dataset_id, experiment_id).await
        }
        (Method::DELETE, [dataset_id, "experiments", experiment_id]) => {
            delete_experiment(
                &storage.pool,
                request.headers(),
                Some(dataset_id),
                experiment_id,
                &query,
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
            update_experiment_result(&storage.pool, request, dataset_id, experiment_id, result_id)
                .await
        }
        (Method::POST, [id, "items", "batch"]) => batch_add_items(&storage.pool, request, id).await,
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
        _ => factory_request_gate::not_found(&request),
    }
}

async fn create_dataset(pool: &PgPool, request: Request) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let Some(name) = value.get("name").and_then(Value::as_str) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    };
    let result = sqlx::query("INSERT INTO mastra_datasets(id,name,description,metadata,\"inputSchema\",\"groundTruthSchema\",\"requestContextSchema\",\"targetType\",\"targetIds\",\"scorerIds\",version,\"createdAt\",\"updatedAt\") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8,$9::jsonb,$10::jsonb,0,now(),now()) RETURNING jsonb_strip_nulls(to_jsonb(mastra_datasets)-'createdAtZ'-'updatedAtZ') || jsonb_build_object('organizationId',\"organizationId\",'projectId',\"projectId\",'candidateKey',\"candidateKey\",'candidateId',\"candidateId\")")
        .bind(value.get("id").and_then(Value::as_str)).bind(name).bind(value.get("description").and_then(Value::as_str)).bind(json_field(&value,"metadata")).bind(json_field(&value,"inputSchema")).bind(json_field(&value,"groundTruthSchema")).bind(json_field(&value,"requestContextSchema")).bind(value.get("targetType").and_then(Value::as_str)).bind(json_field(&value,"targetIds")).bind(json_field(&value,"scorerIds")).fetch_one(pool).await;
    match result {
        Ok(row) => native_json(StatusCode::OK, row.get::<Value, _>(0), &headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating dataset"}),
            &headers,
        ),
    }
}

async fn update_dataset(pool: &PgPool, request: Request, id: &str) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    match sqlx::query("UPDATE mastra_datasets SET name=COALESCE($2,name), description=COALESCE($3,description), metadata=COALESCE($4::jsonb,metadata), \"updatedAt\"=now() WHERE id=$1 RETURNING jsonb_strip_nulls(to_jsonb(mastra_datasets)-'createdAtZ'-'updatedAtZ') || jsonb_build_object('organizationId',\"organizationId\",'projectId',\"projectId\",'candidateKey',\"candidateKey\",'candidateId',\"candidateId\")").bind(id).bind(value.get("name").and_then(Value::as_str)).bind(value.get("description").and_then(Value::as_str)).bind(json_field(&value,"metadata")).fetch_optional(pool).await {
        Ok(Some(row)) => native_json(StatusCode::OK, row.get::<Value,_>(0), &headers),
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {id}")}), &headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset"}), &headers),
    }
}

async fn delete_dataset(pool: &PgPool, headers: &HeaderMap, id: &str, organization_id: Option<&str>, project_id: Option<&str>) -> Response {
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting dataset"}),
                headers,
            );
        }
    };
    let scoped = organization_id.is_some() || project_id.is_some();
    let in_scope = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1 AND ($2::text IS NULL OR \"organizationId\"=$2) AND ($3::text IS NULL OR \"projectId\"=$3) FOR UPDATE)",
    )
    .bind(id)
    .bind(organization_id)
    .bind(project_id)
    .fetch_one(&mut *transaction)
    .await
    {
        Ok(exists) => exists,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting dataset"}),
                headers,
            );
        }
    };
    if !in_scope {
        if scoped {
            return native_json(StatusCode::OK, json!({"success":true}), headers);
        }
        return native_json(StatusCode::NOT_FOUND, json!({"error":"Dataset not found"}), headers);
    }
    if sqlx::query("SELECT id FROM mastra_experiments WHERE \"datasetId\"=$1 ORDER BY id FOR UPDATE")
        .bind(id)
        .fetch_all(&mut *transaction)
        .await
        .is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if sqlx::query("DELETE FROM mastra_experiment_results WHERE \"experimentId\" IN (SELECT id FROM mastra_experiments WHERE \"datasetId\"=$1)")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if sqlx::query("UPDATE mastra_experiments SET \"datasetId\"=NULL,\"datasetVersion\"=NULL WHERE \"datasetId\"=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if sqlx::query("DELETE FROM mastra_dataset_items WHERE \"datasetId\"=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if sqlx::query("DELETE FROM mastra_dataset_versions WHERE \"datasetId\"=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if sqlx::query("DELETE FROM mastra_datasets WHERE id=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await
        .is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if transaction.commit().await.is_err() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    native_json(StatusCode::OK, json!({"success":true}), headers)
}

async fn add_item(pool: &PgPool, request: Request, dataset_id: &str) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if let Some(rejection) = reject_item(&value) {
        return item_rejection_response(rejection, &headers);
    }
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error adding item to dataset"}),
                &headers,
            );
        }
    };
    let (organization_id, project_id) = match lock_dataset_version(&mut transaction, dataset_id).await {
        Ok(Some((_version, organization_id, project_id))) => (organization_id, project_id),
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Dataset not found: {dataset_id}")}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error adding item to dataset"}),
                &headers,
            );
        }
    };
    let groups = if item_external_id(&value).is_some() {
        match fetch_identity_history(&mut transaction, dataset_id, &collect_external_ids(&[value.clone()])).await {
            Ok(groups) => groups,
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error adding item to dataset"}),
                    &headers,
                );
            }
        }
    } else {
        Vec::new()
    };
    let plan = match plan_dataset_items(&[value.clone()], &groups, true) {
        Ok(plan) => plan,
        Err(PlanFailure::Corrupt(external_id)) => return corrupt_history_response(&external_id, &headers),
        Err(PlanFailure::Conflicts(_)) => return identity_conflict_response(&headers),
    };
    match plan.resolutions.first() {
        Some(ItemResolution::Replayed { first_id, external_id }) => {
            let projection = match groups
                .iter()
                .find(|group| group.external_id == *external_id)
                .and_then(|group| group.current_projection.clone())
            {
                Some(projection) => projection,
                None => match current_item_projection(&mut transaction, dataset_id, first_id).await {
                    Ok(Some(projection)) => projection,
                    Ok(None) | Err(_) => {
                        return native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error":"Error adding item to dataset"}),
                            &headers,
                        );
                    }
                },
            };
            if transaction.commit().await.is_err() {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error adding item to dataset"}),
                    &headers,
                );
            }
            native_json(StatusCode::OK, projection, &headers)
        }
        Some(ItemResolution::Inserted(index)) => {
            let Some(item) = plan.inserts.get(*index) else {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error adding item to dataset"}),
                    &headers,
                );
            };
            let version = match sqlx::query_scalar::<_,i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version").bind(dataset_id).fetch_optional(&mut *transaction).await {
                Ok(Some(version)) => version, Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers), Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error adding item to dataset"}), &headers),
            };
            let projection = match insert_planned_item(&mut transaction, dataset_id, version, item, item_external_id(&value), Some(effective_request_context(&value)), organization_id, project_id).await {
                Ok(projection) => projection,
                Err(_) => {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error adding item to dataset"}),
                        &headers,
                    );
                }
            };
            if sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())").bind(dataset_id).bind(version).execute(&mut *transaction).await.is_err() {
                return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error adding item to dataset"}), &headers);
            }
            if transaction.commit().await.is_err() {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error adding item to dataset"}),
                    &headers,
                );
            }
            native_json(StatusCode::OK, projection, &headers)
        }
        None => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error adding item to dataset"}),
            &headers,
        ),
    }
}

async fn get_item(pool: &PgPool, headers: &HeaderMap, dataset_id: &str, item_id: &str) -> Response {
    match sqlx::query_scalar::<_,Value>("SELECT CASE WHEN i.metadata->>'__purged'='true' THEN jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'input',i.input,'groundTruth',i.\"groundTruth\",'expectedTrajectory',i.\"expectedTrajectory\",'toolMocks',i.\"toolMocks\",'unmockedToolPolicy',i.\"unmockedToolPolicy\",'scorerIds',i.\"scorerIds\",'requestContext',i.\"requestContext\",'source',i.source) ELSE jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") END FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\" IS NULL AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).fetch_optional(pool).await {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item not found: {item_id}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting dataset item"}), headers),
}
}

async fn delete_item(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    item_id: &str,
) -> Response {
    match sqlx::query("UPDATE mastra_dataset_items SET \"isDeleted\"=true WHERE id=$1 AND \"datasetId\"=$2 AND \"validTo\" IS NULL").bind(item_id).bind(dataset_id).execute(pool).await {
        Ok(result) if result.rows_affected()>0 => native_json(StatusCode::OK, json!({"success":true}), headers),
        Ok(_) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item not found: {item_id}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error deleting dataset item"}), headers),
    }
}

async fn update_item(pool: &PgPool, request: Request, dataset_id: &str, item_id: &str) -> Response {
    let (headers, patch) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating dataset item"}),
                &headers,
            );
        }
    };
    match lock_item_for_update(&mut transaction, dataset_id, item_id).await {
        Ok(ItemUpdate::Allowed) => {}
        Ok(ItemUpdate::MissingDataset) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Dataset not found: {dataset_id}")}),
                &headers,
            );
        }
        Ok(ItemUpdate::MissingItem) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Item not found: {item_id}")}),
                &headers,
            );
        }
        Ok(ItemUpdate::Purged) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!("Purged dataset item cannot be updated: {item_id}")}),
                &headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "Could not lock dataset item for update");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating dataset item"}),
                &headers,
            );
        }
    }
    let version = match sqlx::query_scalar::<_, i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version")
        .bind(dataset_id).fetch_optional(&mut *transaction).await {
        Ok(Some(version)) => version,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers),
    };
    match sqlx::query("UPDATE mastra_dataset_items SET \"validTo\"=$3 WHERE id=$1 AND \"datasetId\"=$2 AND \"validTo\" IS NULL AND NOT \"isDeleted\"")
        .bind(item_id).bind(dataset_id).bind(version).execute(&mut *transaction).await {
        Ok(result) if result.rows_affected() > 0 => {},
        Ok(_) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item not found: {item_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers),
    }
    let bind_patch = |key: &str| {
        patch
            .get(key)
            .and_then(|value| serde_json::to_string(value).ok())
    };
    let updated = sqlx::query_scalar::<_, Value>("INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"organizationId\",\"projectId\",\"validTo\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") SELECT i.id,i.\"datasetId\",$3,i.\"externalId\",i.\"organizationId\",i.\"projectId\",NULL,false,COALESCE($4::jsonb,i.input),COALESCE($5::jsonb,i.\"groundTruth\"),COALESCE($6::jsonb,i.\"requestContext\"),COALESCE($7::jsonb,i.metadata),COALESCE($8::jsonb,i.source),COALESCE($9::jsonb,i.\"expectedTrajectory\"),COALESCE($10::jsonb,i.\"toolMocks\"),COALESCE($11,i.\"unmockedToolPolicy\"),COALESCE($12::jsonb,i.\"scorerIds\"),i.\"createdAt\",now() FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\"=$3 RETURNING jsonb_strip_nulls(to_jsonb(mastra_dataset_items)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\")")
        .bind(item_id).bind(dataset_id).bind(version).bind(bind_patch("input")).bind(bind_patch("groundTruth")).bind(bind_patch("requestContext")).bind(bind_patch("metadata")).bind(bind_patch("source")).bind(bind_patch("expectedTrajectory")).bind(bind_patch("toolMocks")).bind(patch.get("unmockedToolPolicy").and_then(Value::as_str)).bind(bind_patch("scorerIds")).fetch_optional(&mut *transaction).await;
    let Some(updated) = (match updated {
        Ok(updated) => updated,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating dataset item"}),
                &headers,
            );
        }
    }) else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item not found: {item_id}")}),
            &headers,
        );
    };
    if sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())")
        .bind(dataset_id).bind(version).execute(&mut *transaction).await.is_err() || transaction.commit().await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers);
    }
    native_json(StatusCode::OK, updated, &headers)
}

enum ItemUpdate {
    Allowed,
    MissingDataset,
    MissingItem,
    Purged,
}

async fn lock_item_for_update(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
    item_id: &str,
) -> sqlx::Result<ItemUpdate> {
    if !lock_dataset(transaction, dataset_id).await? {
        return Ok(ItemUpdate::MissingDataset);
    }
    let purged = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (
            SELECT 1 FROM mastra_dataset_items h WHERE h.id=i.id
              AND h."datasetId"=i."datasetId" AND h.metadata->'__purged'='true'::jsonb
        ) FROM mastra_dataset_items i WHERE i.id=$1 AND i."datasetId"=$2
          AND i."validTo" IS NULL AND NOT i."isDeleted" FOR UPDATE"#,
    )
    .bind(item_id)
    .bind(dataset_id)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(match purged {
        Some(true) => ItemUpdate::Purged,
        Some(false) => ItemUpdate::Allowed,
        None => ItemUpdate::MissingItem,
    })
}

async fn purge_item(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    item_id: &str,
) -> Response {
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error purging dataset item data"}),
                headers,
            );
        }
    };
    match purge_target_exists(&mut transaction, dataset_id, item_id).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Item not found: {item_id}")}),
                headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "Could not lock dataset purge target");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error purging dataset item data"}),
                headers,
            );
        }
    }
    if sqlx::query("UPDATE mastra_dataset_items SET input='null'::jsonb,\"groundTruth\"=NULL,\"expectedTrajectory\"=NULL,\"toolMocks\"=NULL,\"unmockedToolPolicy\"=NULL,\"scorerIds\"=NULL,\"requestContext\"=NULL,metadata=jsonb_build_object('__purged',true,'purgedAt',to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')),source=NULL WHERE id=$1 AND \"datasetId\"=$2")
        .bind(item_id).bind(dataset_id).execute(&mut *transaction).await.is_err()
        || sqlx::query("UPDATE mastra_experiment_results SET input='null'::jsonb,output=NULL,\"groundTruth\"=NULL,error=NULL,\"toolMockReport\"=NULL,tags=NULL,comment=NULL,metadata=jsonb_build_object('__purged',true,'purgedAt',to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')) WHERE \"itemId\"=$1 AND \"experimentId\" IN (SELECT id FROM mastra_experiments WHERE \"datasetId\"=$2)")
            .bind(item_id).bind(dataset_id).execute(&mut *transaction).await.is_err()
        || transaction.commit().await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error purging dataset item data"}), headers);
    }
    native_json(StatusCode::OK, json!({"success":true}), headers)
}

async fn lock_dataset(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query_scalar::<_, i32>("SELECT 1 FROM mastra_datasets WHERE id=$1 FOR UPDATE")
            .bind(dataset_id)
            .fetch_optional(&mut **transaction)
            .await?
            .is_some(),
    )
}

async fn lock_dataset_version(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
) -> sqlx::Result<Option<(i32, Option<String>, Option<String>)>> {
    Ok(sqlx::query_as::<_, (i32, Option<String>, Option<String>)>(
        "SELECT version,\"organizationId\",\"projectId\" FROM mastra_datasets WHERE id=$1 FOR UPDATE",
    )
    .bind(dataset_id)
    .fetch_optional(&mut **transaction)
    .await?)
}

async fn purge_target_exists(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
    item_id: &str,
) -> sqlx::Result<bool> {
    if !lock_dataset(transaction, dataset_id).await? {
        return Ok(false);
    }
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2)",
    )
    .bind(item_id)
    .bind(dataset_id)
    .fetch_one(&mut **transaction)
    .await
}

async fn list_versions(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    query: &str,
) -> Response {
    if !matches!(
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
            .bind(dataset_id)
            .fetch_one(pool)
            .await,
        Ok(true)
    ) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        );
    }
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value)
        .max(0);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(10, |value| value)
        .max(1);
    let offset = page.saturating_mul(per_page);
    match sqlx::query_as::<_, (Value, i64)>("SELECT COALESCE(jsonb_agg(to_jsonb(v)-'createdAtZ' ORDER BY v.version DESC),'[]'::jsonb),(SELECT count(*) FROM mastra_dataset_versions WHERE \"datasetId\"=$1) FROM (SELECT * FROM mastra_dataset_versions WHERE \"datasetId\"=$1 ORDER BY version DESC LIMIT $2 OFFSET $3) v").bind(dataset_id).bind(per_page).bind(offset).fetch_one(pool).await {
        Ok((versions, total)) => native_json(StatusCode::OK, json!({"versions":versions,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error listing dataset versions"}), headers),
    }
}

async fn item_history(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    item_id: &str,
) -> Response {
    let exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
            .bind(dataset_id)
            .fetch_one(pool)
            .await;
    if !matches!(exists, Ok(true)) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        );
    }
    match sqlx::query_scalar::<_, Value>("SELECT COALESCE(jsonb_agg((CASE WHEN i.metadata->>'__purged'='true' THEN jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'input',i.input,'groundTruth',i.\"groundTruth\",'expectedTrajectory',i.\"expectedTrajectory\",'toolMocks',i.\"toolMocks\",'unmockedToolPolicy',i.\"unmockedToolPolicy\",'scorerIds',i.\"scorerIds\",'requestContext',i.\"requestContext\",'source',i.source,'validTo',i.\"validTo\",'isDeleted',i.\"isDeleted\") ELSE jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'validTo',i.\"validTo\",'isDeleted',i.\"isDeleted\") END) ORDER BY i.\"datasetVersion\" DESC),'[]'::jsonb) FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2").bind(item_id).bind(dataset_id).fetch_one(pool).await {
        Ok(history) => native_json(StatusCode::OK, json!({"history":history}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error listing item history"}), headers),
    }
}

async fn item_version(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    item_id: &str,
    version: &str,
) -> Response {
    let Ok(version) = version.parse::<i32>() else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid path parameters","issues":[{"field":"datasetVersion","message":"Invalid input: expected number, received NaN"}]}),
            headers,
        );
    };
    match sqlx::query_scalar::<_, Value>("SELECT jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"datasetVersion\"<=$3 AND (i.\"validTo\" IS NULL OR i.\"validTo\">$3) AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).bind(version).fetch_optional(pool).await {
        Ok(Some(item)) => native_json(StatusCode::OK, item, headers),
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item {item_id} not found at version {version}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting item version"}), headers),
    }
}

async fn batch_add_items(pool: &PgPool, request: Request, dataset_id: &str) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let Some(items) = value.get("items").and_then(Value::as_array) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"items is required"}),
            &headers,
        );
    };
    if items.is_empty() {
        return native_json(StatusCode::OK, json!({"items":[],"count":0}), &headers);
    }
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error batch inserting items"}),
                &headers,
            );
        }
    };
    let (organization_id, project_id) = match lock_dataset_version(&mut transaction, dataset_id).await {
        Ok(Some((_version, organization_id, project_id))) => (organization_id, project_id),
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Dataset not found: {dataset_id}")}),
                &headers,
            );
        }
        Err(_error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error batch inserting items"}),
                &headers,
            );
        }
    };
    for item in items {
        if let Some(rejection) = reject_item(item) {
            return item_rejection_response(rejection, &headers);
        }
    }
    let external_ids = collect_external_ids(items);
    let groups = if external_ids.is_empty() {
        Vec::new()
    } else {
        match fetch_identity_history(&mut transaction, dataset_id, &external_ids).await {
            Ok(groups) => groups,
            Err(error) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error batch inserting items"}),
                    &headers,
                );
            }
        }
    };
    let plan = match plan_dataset_items(items, &groups, false) {
        Ok(plan) => plan,
        Err(PlanFailure::Corrupt(external_id)) => return corrupt_history_response(&external_id, &headers),
        Err(PlanFailure::Conflicts(_)) => return identity_conflict_response(&headers),
    };
    let mut inserted_projections: Vec<Option<Value>> = vec![None; plan.inserts.len()];
    if !plan.inserts.is_empty() {
        let version = match sqlx::query_scalar::<_, i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version").bind(dataset_id).fetch_optional(&mut *transaction).await {
            Ok(Some(version)) => version,
            Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error batch inserting items"}), &headers),
        };
        for (index, item) in plan.inserts.iter().enumerate() {
            let external_id = item_external_id(item);
            let request_context = submitted_request_context(item);
            let request_context = if request_context.is_null() { None } else { Some(request_context) };
            match insert_planned_item(&mut transaction, dataset_id, version, item, external_id, request_context, organization_id.clone(), project_id.clone()).await {
                Ok(projection) => {
                    if let Some(slot) = inserted_projections.get_mut(index) {
                        *slot = Some(projection);
                    }
                }
                Err(error) => {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error batch inserting items"}),
                        &headers,
                    );
                }
            }
        }
        match sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())").bind(dataset_id).bind(version).execute(&mut *transaction).await {
            Ok(_) => {}
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error batch inserting items"}), &headers),
        }
    }
    let mut projection_cache: std::collections::HashMap<&str, Value> =
        std::collections::HashMap::with_capacity(groups.len());
    for group in &groups {
        if let Some(projection) = &group.current_projection {
            projection_cache.insert(group.external_id.as_str(), projection.clone());
        }
    }
    let mut added = Vec::with_capacity(plan.resolutions.len());
    for resolution in &plan.resolutions {
        match resolution {
            ItemResolution::Inserted(index) => {
                match inserted_projections.get(*index).cloned().flatten() {
                    Some(projection) => added.push(projection),
                    None => {
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error batch inserting items"}),
                        &headers,
                    );
                    }
                }
            }
            ItemResolution::Replayed { first_id, external_id } => {
                let projection = match projection_cache.get(external_id.as_str()) {
                    Some(projection) => projection.clone(),
                    None => match current_item_projection(&mut transaction, dataset_id, first_id).await {
                        Ok(Some(projection)) => projection,
                        Ok(None) | Err(_) => {
                            return native_json(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({"error":"Error batch inserting items"}),
                                &headers,
                            );
                        }
                    },
                };
                added.push(projection);
            }
        }
    }
    if transaction.commit().await.is_err() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error batch inserting items"}),
            &headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"count":added.len(),"items":added}),
        &headers,
    )
}

async fn batch_delete_items(pool: &PgPool, request: Request, dataset_id: &str) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let Some(ids) = value.get("itemIds").and_then(Value::as_array) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"itemIds is required"}),
            &headers,
        );
    };
    if ids.is_empty() {
        return native_json(
            StatusCode::OK,
            json!({"success":true,"deletedCount":0}),
            &headers,
        );
    }
    let item_ids: Vec<String> = ids
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error bulk deleting items"}),
                &headers,
            );
        }
    };
    let version = match sqlx::query_scalar::<_, i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version").bind(dataset_id).fetch_optional(&mut *transaction).await {
        Ok(Some(version)) => version,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error bulk deleting items"}), &headers),
    };
    if sqlx::query("UPDATE mastra_dataset_items SET \"validTo\"=$3 WHERE \"datasetId\"=$1 AND id=ANY($2) AND \"validTo\" IS NULL AND NOT \"isDeleted\"").bind(dataset_id).bind(&item_ids).bind(version).execute(&mut *transaction).await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error bulk deleting items"}), &headers);
    }
    if sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())").bind(dataset_id).bind(version).execute(&mut *transaction).await.is_err() || transaction.commit().await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error bulk deleting items"}), &headers);
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"deletedCount":ids.len()}),
        &headers,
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

fn json_type_name(value: Option<&Value>) -> &'static str {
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

#[cfg(test)]
#[path = "factory-mastra-api-datasets-tests.rs"]
mod tests;
