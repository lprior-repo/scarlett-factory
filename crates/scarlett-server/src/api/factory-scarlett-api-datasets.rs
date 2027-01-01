use super::*;
use axum::{Extension, extract::State, http::Method, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, types::Json};
use std::collections::{HashMap, HashSet};

#[path = "factory-scarlett-api-datasets-analysis.rs"]
mod analysis;
#[path = "factory-scarlett-api-datasets-experiments.rs"]
mod experiments;
#[path = "factory-scarlett-api-datasets-idempotency.rs"]
mod idempotency;
#[path = "factory-scarlett-api-datasets-item-schemas.rs"]
mod item_schemas;
#[path = "factory-scarlett-api-datasets-item-writes.rs"]
mod item_writes;
#[path = "factory-scarlett-api-datasets-managed.rs"]
pub(crate) mod managed;
#[path = "factory-scarlett-api-datasets-structured.rs"]
mod structured;
#[path = "factory-scarlett-api-datasets-targeted-scoring.rs"]
pub(super) mod targeted_scoring;
use analysis::*;
use experiments::*;
use item_writes::{add_item, batch_add_items};

const BODY_LIMIT: usize = 4_718_592;
const DATASET_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_datasets (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, metadata JSONB, \"inputSchema\" JSONB, \"groundTruthSchema\" JSONB, \"requestContextSchema\" JSONB, tags JSONB, \"targetType\" TEXT, \"targetIds\" JSONB, \"scorerIds\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"candidateKey\" TEXT, \"candidateId\" TEXT, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL)";
const ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_dataset_items (id TEXT NOT NULL, \"datasetId\" TEXT NOT NULL, \"datasetVersion\" INTEGER NOT NULL, \"externalId\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"validTo\" INTEGER, \"isDeleted\" BOOLEAN NOT NULL DEFAULT FALSE, input JSONB NOT NULL, \"groundTruth\" JSONB, \"requestContext\" JSONB, metadata JSONB, source JSONB, \"expectedTrajectory\" JSONB, \"toolMocks\" JSONB, \"unmockedToolPolicy\" TEXT, \"scorerIds\" JSONB, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL, PRIMARY KEY (id, \"datasetVersion\"))";
const ITEMS_IDENTITY_INDEX_DDL: &str = "CREATE INDEX IF NOT EXISTS scarlett_dataset_items_identity_idx ON scarlett_dataset_items(\"datasetId\", \"externalId\")";
const VERSIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_dataset_versions (id TEXT PRIMARY KEY, \"datasetId\" TEXT NOT NULL, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"createdAtZ\" TIMESTAMP)";
const EXPERIMENTS_DDL: &str = "CREATE TABLE IF NOT EXISTS scarlett_experiments (id TEXT PRIMARY KEY, name TEXT, description TEXT, metadata JSONB, provenance JSONB, \"runnerAttestation\" JSONB, \"experimentSetId\" TEXT, \"comparisonId\" TEXT, \"variantId\" TEXT, \"trialIndex\" INTEGER, \"datasetId\" TEXT, \"datasetVersion\" INTEGER, \"targetType\" TEXT, \"targetId\" TEXT, \"scorerIds\" JSONB, \"scorerVersions\" JSONB, status TEXT NOT NULL, \"totalItems\" INTEGER NOT NULL, \"succeededCount\" INTEGER NOT NULL, \"failedCount\" INTEGER NOT NULL, \"skippedCount\" INTEGER NOT NULL DEFAULT 0, \"startedAt\" TIMESTAMP, \"completedAt\" TIMESTAMP, \"startedAtZ\" TIMESTAMPTZ, \"completedAtZ\" TIMESTAMPTZ, \"agentVersion\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP, \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMP)";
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
    factory_scarlett_api_stored_agents::invalid_body(headers)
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

fn query_values(query: &str, key: &str) -> Vec<String> {
    form_urlencoded::parse(query.as_bytes())
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
        .collect()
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

async fn dataset_tenant_exists(pool: &PgPool, dataset_id: &str, organization: Option<&str>, project: Option<&str>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM scarlett_datasets WHERE id=$1 AND ($2::text IS NULL OR \"organizationId\"=$2) AND ($3::text IS NULL OR \"projectId\"=$3))").bind(dataset_id).bind(organization).bind(project).fetch_one(pool).await
}
async fn dataset_exists(pool: &PgPool, dataset_id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM scarlett_datasets WHERE id=$1)")
        .bind(dataset_id)
        .fetch_one(pool)
        .await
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
    if let Some(response) = validate_pagination(query, headers) {
        return response;
    }
    let page = match query_value(query, "page").map(|value| value.parse::<i64>()) {
        None => 0,
        Some(Ok(page)) if (0..=9_007_199_254_740_991).contains(&page) => page,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Invalid input: expected nonnegative safe integer"}]}),
                headers,
            );
        }
    };
    let per_page = match query_value(query, "perPage").map(|value| value.parse::<i64>()) {
        None => 10,
        Some(Ok(per_page)) if (0..=9_007_199_254_740_991).contains(&per_page) => per_page.min(100),
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"perPage","message":"Invalid input: expected nonnegative safe integer"}]}),
                headers,
            );
        }
    };
    let empty_page = per_page == 0;
    let offset = page.saturating_mul(per_page);
    let target_type = query_value(query, "targetType");
    if target_type
        .as_deref()
        .is_some_and(|value| !["agent", "workflow", "scorer", "processor"].contains(&value))
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"targetType","message":"Invalid option"}]}),
            headers,
        );
    }
    let target_ids = query_values(query, "targetIds");
    let dataset_id_values = query_values(query, "datasetIds");
    if dataset_id_values.len() > 100 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"datasetIds","message":"Too big: expected array to have <=100 items"}]}),
            headers,
        );
    }
    let dataset_ids_present = !dataset_id_values.is_empty();
    let dataset_ids = dataset_id_values;
    let order_field = query_value(query, "field").or_else(|| query_value(query, "orderBy[field]"));
    let order_direction =
        query_value(query, "direction").or_else(|| query_value(query, "orderBy[direction]"));
    if order_field.is_some() != order_direction.is_some() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"orderBy","message":"Invalid input"}]}),
            headers,
        );
    }
    let sort_column = match order_field.as_deref() {
        None | Some("createdAt") => "createdAt",
        Some("name") => "name",
        Some("updatedAt") => "updatedAt",
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"orderBy.field","message":"Invalid option"}]}),
                headers,
            );
        }
    };
    let direction = match order_direction.as_deref() {
        None | Some("DESC") => "DESC",
        Some("ASC") => "ASC",
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"orderBy.direction","message":"Invalid option"}]}),
                headers,
            );
        }
    };
    let order = format!("d.\"{sort_column}\" {direction},d.id");
    let sql = format!(
        "WITH filtered AS (SELECT * FROM scarlett_datasets d WHERE ($1::text IS NULL OR d.\"targetType\"=$1) AND (cardinality($2::text[])=0 OR jsonb_exists_any(d.\"targetIds\",$2)) AND (NOT $3::boolean OR d.id=ANY($4))) SELECT COALESCE((SELECT jsonb_agg((SELECT jsonb_object_agg(field.key,field.value) FROM jsonb_each(to_jsonb(d)-ARRAY['createdAtZ','updatedAtZ','organizationId','projectId','candidateKey','candidateId']) AS field(key,value) WHERE field.value <> 'null'::jsonb) ORDER BY {order}) FROM (SELECT * FROM filtered d ORDER BY {order} LIMIT CASE WHEN $7::boolean THEN NULL ELSE $5 END OFFSET CASE WHEN $7::boolean THEN 0 ELSE $6 END) d),'[]'::jsonb),(SELECT count(*) FROM filtered)"
    );
    let result = sqlx::query_as::<_, (Value, i64)>(&sql)
        .bind(target_type)
        .bind(&target_ids)
        .bind(dataset_ids_present)
        .bind(&dataset_ids)
        .bind(per_page)
        .bind(offset)
        .bind(dataset_ids_present)
        .fetch_one(pool)
        .await;
    match result {
        Ok((datasets, total)) => native_json(
            StatusCode::OK,
            json!({"datasets":datasets,"pagination":{"total":total,"page":if dataset_ids_present { 0 } else { page },"perPage":if dataset_ids_present || empty_page { Value::Bool(false) } else { json!(per_page) },"hasMore":if dataset_ids_present { false } else if empty_page { total>0 } else { offset.saturating_add(per_page)<total}}}),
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
        "SELECT (SELECT jsonb_object_agg(field.key,field.value) FROM jsonb_each(to_jsonb(d)-ARRAY['createdAtZ','updatedAtZ','organizationId','projectId','candidateKey','candidateId']) AS field(key,value) WHERE field.value <> 'null'::jsonb) FROM scarlett_datasets d WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(value)) => native_json(StatusCode::OK, value, headers),
        Ok(None) => dataset_not_found(headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error getting dataset"}),
            headers,
        ),
    }
}

fn redact_item_ownership(item: &mut Value) {
    if let Some(item) = item.as_object_mut() {
        item.remove("organizationId");
        item.remove("projectId");
    }
}

async fn dataset_items(pool: &PgPool, headers: &HeaderMap, id: &str, query: &str) -> Response {
    if matches!(dataset_exists(pool, id).await, Ok(false)) {
        return dataset_not_found(headers);
    }
    let version = match query_value(query, "version") {
        Some(value) => match value.parse::<i32>() {
            Ok(version) => Some(version),
            Err(_) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid query parameters","issues":[{"field":"version","message":"Invalid input: expected number, received NaN"}]}),
                    headers,
                );
            }
        },
        None => None,
    };
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(10);
    let offset = page.saturating_mul(per_page);
    let search = query_value(query, "search")
        .filter(|value| !value.is_empty())
        .map(|term| format!("%{term}%"));
    let result = sqlx::query_as::<_, (Value, i64)>(r#"
        WITH filtered AS (
            SELECT i.* FROM scarlett_dataset_items i
            WHERE i."datasetId"=$1 AND NOT i."isDeleted"
              AND (($2::integer IS NULL AND i."validTo" IS NULL)
                   OR (i."datasetVersion" <= $2 AND (i."validTo" IS NULL OR i."validTo" > $2)))
              AND ($3::text IS NULL OR i.input::text ILIKE $3 OR COALESCE(i."groundTruth"::text, '') ILIKE $3)
        )
        SELECT COALESCE(jsonb_agg((CASE WHEN i.metadata->>'__purged'='true'
            THEN (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i."externalId",'organizationId',i."organizationId",'projectId',i."projectId",'input',i.input,'groundTruth',i."groundTruth",'expectedTrajectory',i."expectedTrajectory",'toolMocks',i."toolMocks",'unmockedToolPolicy',i."unmockedToolPolicy",'scorerIds',i."scorerIds",'requestContext',i."requestContext",'source',i.source)
            ELSE (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i."externalId",'organizationId',i."organizationId",'projectId',i."projectId") END)
            ORDER BY i."createdAt" DESC,i.id COLLATE "C" ASC),'[]'::jsonb),
            (SELECT count(*) FROM filtered)
        FROM (SELECT * FROM filtered ORDER BY "createdAt" DESC,id COLLATE "C" ASC LIMIT $4 OFFSET $5) i
    "#)
        .bind(id).bind(version).bind(search).bind(per_page).bind(offset).fetch_one(pool).await;
    match result {
        Ok((mut items, total)) => {
            if let Some(items) = items.as_array_mut() {
                items.iter_mut().for_each(redact_item_ownership);
            }
            let has_more = offset.saturating_add(per_page) < total;
            native_json(
                StatusCode::OK,
                json!({"items":items,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":has_more}}),
                headers,
            )
        }
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing dataset items"}),
            headers,
        ),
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
    if let Some(id) = segments.first().copied().filter(|id| *id != "cluster-failures") {
        match dataset_tenant_exists(&storage.pool, id, query_value(&query, "organizationId").as_deref(), query_value(&query, "projectId").as_deref()).await
        {
            Ok(true) => {}
            Ok(false) => {
                return dataset_not_found(request.headers());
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
        (Method::DELETE, [id]) => {
            delete_dataset(
                &storage.pool,
                request.headers(),
                id,
                query_value(&query, "organizationId").as_deref(),
                query_value(&query, "projectId").as_deref(),
            )
            .await
        }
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
            targeted_run::run_experiment_item(
                &storage.pool,
                request,
                dataset_id,
                experiment_id,
                item_id,
            )
            .await
        }
        (Method::POST, [id, "experiments"]) => {
            create_experiment(State(original), &storage, request, id).await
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
    if let Some(response) = reject_unknown_fields(
        &value,
        &[
            "name",
            "description",
            "metadata",
            "inputSchema",
            "groundTruthSchema",
            "requestContextSchema",
            "targetType",
            "targetIds",
            "scorerIds",
        ],
        &headers,
    ) {
        return response;
    }
    let Some(name) = value.get("name").and_then(Value::as_str) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    };
    let result = sqlx::query("INSERT INTO scarlett_datasets(id,name,description,metadata,\"inputSchema\",\"groundTruthSchema\",\"requestContextSchema\",\"targetType\",\"targetIds\",\"scorerIds\",version,\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3::jsonb,$4::jsonb,$5::jsonb,$6::jsonb,$7,$8::jsonb,$9::jsonb,0,now(),now()) RETURNING (SELECT jsonb_object_agg(field.key,field.value) FROM jsonb_each(to_jsonb(scarlett_datasets)-ARRAY['createdAtZ','updatedAtZ','organizationId','projectId','candidateKey','candidateId']) AS field(key,value) WHERE field.value <> 'null'::jsonb)")
        .bind(name).bind(value.get("description").and_then(Value::as_str)).bind(json_field(&value,"metadata")).bind(json_field(&value,"inputSchema")).bind(json_field(&value,"groundTruthSchema")).bind(json_field(&value,"requestContextSchema")).bind(value.get("targetType").and_then(Value::as_str)).bind(json_field(&value,"targetIds")).bind(json_field(&value,"scorerIds")).fetch_one(pool).await;
    match result {
        Ok(row) => native_json(StatusCode::OK, row.get::<Value, _>(0), &headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating dataset"}),
            &headers,
        ),
    }
}

fn dataset_patch_issue(value: &Value) -> Option<Value> {
    if !value.is_object() {
        return Some(json!({
            "field":"body",
            "message":format!("Invalid input: expected object, received {}", json_type_name(Some(value)))
        }));
    }
    for (field, expected, nullable) in [
        ("name", "string", false),
        ("description", "string", false),
        ("metadata", "object", false),
        ("inputSchema", "object", true),
        ("groundTruthSchema", "object", true),
        ("requestContextSchema", "object", true),
        ("tags", "array of strings", false),
        ("targetType", "string", false),
        ("targetIds", "array of strings", false),
        ("scorerIds", "array of strings", true),
    ] {
        let Some(item) = value.get(field) else {
            continue;
        };
        if nullable && item.is_null() {
            continue;
        }
        let valid = match expected {
            "string" => item.is_string(),
            "object" => item.is_object(),
            "array of strings" => item
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            _ => false,
        };
        if !valid {
            return Some(json!({
                "field":field,
                "message":format!("Invalid input: expected {expected}, received {}", json_type_name(Some(item)))
            }));
        }
    }
    None
}

async fn update_dataset(pool: &PgPool, request: Request, id: &str) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if let Some(response) = reject_unknown_fields(
        &value,
        &[
            "name",
            "description",
            "metadata",
            "inputSchema",
            "groundTruthSchema",
            "requestContextSchema",
            "tags",
            "targetType",
            "targetIds",
            "scorerIds",
        ],
        &headers,
    ) {
        return response;
    }
    if let Some(issue) = dataset_patch_issue(&value) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[issue]}),
            &headers,
        );
    }
    match sqlx::query(
        r#"UPDATE scarlett_datasets SET
            name=CASE WHEN $2 ? 'name' THEN COALESCE($2->>'name',name) ELSE name END,
            description=CASE WHEN $2 ? 'description' THEN COALESCE($2->>'description',description) ELSE description END,
            metadata=CASE WHEN $2 ? 'metadata' THEN $2->'metadata' ELSE metadata END,
            "inputSchema"=CASE WHEN $2 ? 'inputSchema' THEN NULLIF($2->'inputSchema','null'::jsonb) ELSE "inputSchema" END,
            "groundTruthSchema"=CASE WHEN $2 ? 'groundTruthSchema' THEN NULLIF($2->'groundTruthSchema','null'::jsonb) ELSE "groundTruthSchema" END,
            "requestContextSchema"=CASE WHEN $2 ? 'requestContextSchema' THEN NULLIF($2->'requestContextSchema','null'::jsonb) ELSE "requestContextSchema" END,
            tags=CASE WHEN $2 ? 'tags' THEN $2->'tags' ELSE tags END,
            "targetType"=CASE WHEN $2 ? 'targetType' THEN COALESCE($2->>'targetType',"targetType") ELSE "targetType" END,
            "targetIds"=CASE WHEN $2 ? 'targetIds' THEN $2->'targetIds' ELSE "targetIds" END,
            "scorerIds"=CASE WHEN $2 ? 'scorerIds' THEN NULLIF($2->'scorerIds','null'::jsonb) ELSE "scorerIds" END,
            "updatedAt"=now()
           WHERE id=$1
           RETURNING (SELECT jsonb_object_agg(field.key,field.value) FROM jsonb_each(to_jsonb(scarlett_datasets)-ARRAY['createdAtZ','updatedAtZ','organizationId','projectId','candidateKey','candidateId']) AS field(key,value) WHERE field.value <> 'null'::jsonb)"#,
    )
    .bind(id)
    .bind(Json(value))
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => {
            let mut value = row.get::<Value, _>(0);
            if let Some(object) = value.as_object_mut() {
                for field in ["organizationId", "projectId", "candidateKey", "candidateId"] {
                    object.remove(field);
                }
            }
            native_json(StatusCode::OK, value, &headers)
        }
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {id}")}), &headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset"}), &headers),
    }
}

async fn delete_dataset(
    pool: &PgPool,
    headers: &HeaderMap,
    id: &str,
    organization_id: Option<&str>,
    project_id: Option<&str>,
) -> Response {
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
    let in_scope = match sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM scarlett_datasets WHERE id=$1 AND ($2::text IS NULL OR \"organizationId\"=$2) AND ($3::text IS NULL OR \"projectId\"=$3) FOR UPDATE",
    )
    .bind(id)
    .bind(organization_id)
    .bind(project_id)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(exists) => exists.is_some(),
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting dataset"}),
                headers,
            );
        }
    };
    if !in_scope {
        transaction.rollback().await.ok();
        return if scoped {
            native_json(StatusCode::OK, json!({"success":true}), headers)
        } else {
            dataset_not_found(headers)
        };
    }
    if sqlx::query(
        "SELECT id FROM scarlett_experiments WHERE \"datasetId\"=$1 ORDER BY id FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut *transaction)
    .await
    .is_err()
    {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    let active_managed_runs = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs
        WHERE "datasetId"=$1 AND status IN ('pending','running')
    )"#,
    )
    .bind(id)
    .fetch_one(&mut *transaction)
    .await;
    match active_managed_runs {
        Ok(true) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::CONFLICT,
                json!({"error":"Dataset has managed experiments that are still running"}),
                headers,
            );
        }
        Ok(false) => {}
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting dataset"}),
                headers,
            );
        }
    }
    let del_jobs = sqlx::query("DELETE FROM scarlett_dataset_run_jobs WHERE \"datasetId\"=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await;
    let discard = targeted_scoring::discard(&mut transaction, Some(id), None, None).await;
    let del_results = sqlx::query("DELETE FROM scarlett_experiment_results WHERE \"experimentId\" IN (SELECT id FROM scarlett_experiments WHERE \"datasetId\"=$1)")
        .bind(id)
        .execute(&mut *transaction)
        .await;
    if del_jobs.is_err() || discard.is_err() || del_results.is_err() {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        );
    }
    if sqlx::query("UPDATE scarlett_experiments SET \"datasetId\"=NULL,\"datasetVersion\"=NULL WHERE \"datasetId\"=$1")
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
    if sqlx::query("DELETE FROM scarlett_dataset_items WHERE \"datasetId\"=$1")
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
    if sqlx::query("DELETE FROM scarlett_dataset_versions WHERE \"datasetId\"=$1")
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
    if sqlx::query("DELETE FROM scarlett_datasets WHERE id=$1")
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

async fn get_item(pool: &PgPool, headers: &HeaderMap, dataset_id: &str, item_id: &str) -> Response {
    match sqlx::query_scalar::<_,Value>("SELECT CASE WHEN i.metadata->>'__purged'='true' THEN (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'input',i.input,'groundTruth',i.\"groundTruth\",'expectedTrajectory',i.\"expectedTrajectory\",'toolMocks',i.\"toolMocks\",'unmockedToolPolicy',i.\"unmockedToolPolicy\",'scorerIds',i.\"scorerIds\",'requestContext',i.\"requestContext\",'source',i.source) ELSE (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") END FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\" IS NULL AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).fetch_optional(pool).await {
        Ok(Some(mut value)) => {
            redact_item_ownership(&mut value);
            native_json(StatusCode::OK, value, headers)
        }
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
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting dataset item"}),
                headers,
            );
        }
    };
    if !matches!(lock_dataset(&mut transaction, dataset_id).await, Ok(true)) {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item not found: {item_id}")}),
            headers,
        );
    }
    let active_run = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs j
        WHERE j."datasetId"=$1 AND j."itemId"=$2 AND j.status IN ('pending','running')
        AND (j."itemDatasetVersion" = (
            SELECT i."datasetVersion" FROM scarlett_dataset_items i
            WHERE i.id=$2 AND i."datasetId"=$1 AND i."validTo" IS NULL
        ) OR EXISTS (
            SELECT 1 FROM scarlett_experiments e
            WHERE e.id=j."experimentId" AND e."datasetId"=$1
              AND (e."datasetVersion" IS NULL OR e."datasetVersion" > (
                  SELECT COALESCE(MAX(version),0) FROM scarlett_datasets WHERE id=$1
              ))
        ))
    )"#,
    )
    .bind(dataset_id)
    .bind(item_id)
    .fetch_one(&mut *transaction)
    .await;
    match active_run {
        Ok(true) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::CONFLICT,
                json!({"error":"Dataset item is pinned by an active managed experiment"}),
                headers,
            );
        }
        Ok(false) => {}
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting dataset item"}),
                headers,
            );
        }
    }
    match record_deletions(transaction, dataset_id, &[item_id]).await {
        Ok(0) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item not found: {item_id}")}),
            headers,
        ),
        Ok(_) => native_json(StatusCode::OK, json!({"success":true}), headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset item"}),
            headers,
        ),
    }
}

async fn record_deletions(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
    item_ids: &[&str],
) -> Result<u64, sqlx::Error> {
    let version: i32 = sqlx::query_scalar(
        r#"UPDATE scarlett_datasets SET version=version+1,"updatedAt"=now() WHERE id=$1 RETURNING version"#,
    ).bind(dataset_id).fetch_one(&mut *tx).await?;
    let inserted = sqlx::query(
        r#"
        WITH closed AS (
            UPDATE scarlett_dataset_items SET "validTo"=$3
            WHERE "datasetId"=$1 AND id=ANY($2) AND "validTo" IS NULL AND NOT "isDeleted"
            RETURNING *
        )
        INSERT INTO scarlett_dataset_items (
            id,"datasetId","datasetVersion","externalId","organizationId","projectId","isDeleted",
            input,"groundTruth","requestContext",metadata,source,"expectedTrajectory","toolMocks",
            "unmockedToolPolicy","scorerIds","createdAt","updatedAt"
        ) SELECT id,"datasetId",$3,"externalId","organizationId","projectId",true,
            input,"groundTruth","requestContext",metadata,source,"expectedTrajectory","toolMocks",
            "unmockedToolPolicy","scorerIds","createdAt",now() FROM closed
    "#,
    )
    .bind(dataset_id)
    .bind(item_ids)
    .bind(version)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(0);
    }
    sqlx::query(
        r#"INSERT INTO scarlett_dataset_versions(id,"datasetId",version,"createdAt","createdAtZ")
                   VALUES(gen_random_uuid()::text,$1,$2,now(),now())"#,
    )
    .bind(dataset_id)
    .bind(version)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(inserted.rows_affected())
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
    if !matches!(lock_dataset(&mut transaction, dataset_id).await, Ok(true)) {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Dataset not found: {dataset_id}")}),
            &headers,
        );
    }
    let active_run = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs j
        JOIN scarlett_experiments e ON e.id=j."experimentId"
        WHERE j."datasetId"=$1 AND j."itemId"=$2 AND j.status IN ('pending','running')
        AND (e."datasetVersion" IS NULL OR e."datasetVersion" > (
            SELECT COALESCE(MAX(version),0) FROM scarlett_datasets WHERE id=$1
        ))
    )"#,
    )
    .bind(dataset_id)
    .bind(item_id)
    .fetch_one(&mut *transaction)
    .await;
    if matches!(active_run, Ok(true)) {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"Dataset item is pinned by an active managed experiment"}),
            &headers,
        );
    }
    if active_run.is_err() {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"Dataset item is pinned by an active managed experiment (query error)"}),
            &headers,
        );
    }
    let item_update = lock_item_for_update(&mut transaction, dataset_id, item_id).await;
    match item_update {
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
                StatusCode::CONFLICT,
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
    match item_schemas::ItemSchemas::load(&mut transaction, dataset_id).await {
        Ok(schemas) => {
            if let Err(message) = schemas.check(&patch) {
                return native_json(StatusCode::BAD_REQUEST, json!({"error":message}), &headers);
            }
        }
        Err(error) => {
            tracing::error!(%error, "Could not read the dataset item schemas");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating dataset item"}),
                &headers,
            );
        }
    }
    let version = match sqlx::query_scalar::<_, i32>("UPDATE scarlett_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version")
        .bind(dataset_id).fetch_optional(&mut *transaction).await {
        Ok(Some(version)) => version,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers),
    };
    match sqlx::query("UPDATE scarlett_dataset_items SET \"validTo\"=$3 WHERE id=$1 AND \"datasetId\"=$2 AND \"validTo\" IS NULL AND NOT \"isDeleted\"")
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
    let updated = sqlx::query_scalar::<_, Value>("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"organizationId\",\"projectId\",\"validTo\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") SELECT i.id,i.\"datasetId\",$3,i.\"externalId\",i.\"organizationId\",i.\"projectId\",NULL,false,COALESCE($4::jsonb,i.input),COALESCE($5::jsonb,i.\"groundTruth\"),COALESCE($6::jsonb,i.\"requestContext\"),COALESCE($7::jsonb,i.metadata),COALESCE($8::jsonb,i.source),COALESCE($9::jsonb,i.\"expectedTrajectory\"),COALESCE($10::jsonb,i.\"toolMocks\"),COALESCE($11,i.\"unmockedToolPolicy\"),COALESCE($12::jsonb,i.\"scorerIds\"),i.\"createdAt\",now() FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\"=$3 RETURNING (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(scarlett_dataset_items)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\")")
        .bind(item_id).bind(dataset_id).bind(version).bind(bind_patch("input")).bind(bind_patch("groundTruth")).bind(bind_patch("requestContext")).bind(bind_patch("metadata")).bind(bind_patch("source")).bind(bind_patch("expectedTrajectory")).bind(bind_patch("toolMocks")).bind(patch.get("unmockedToolPolicy").and_then(Value::as_str)).bind(bind_patch("scorerIds")).fetch_optional(&mut *transaction).await;
    let Some(mut updated) = (match updated {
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
    if sqlx::query("INSERT INTO scarlett_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())")
        .bind(dataset_id).bind(version).execute(&mut *transaction).await.is_err() || transaction.commit().await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers);
    }
    redact_item_ownership(&mut updated);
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
            SELECT 1 FROM scarlett_dataset_items h WHERE h.id=i.id
              AND h."datasetId"=i."datasetId" AND h.metadata->'__purged'='true'::jsonb
        ) FROM scarlett_dataset_items i WHERE i.id=$1 AND i."datasetId"=$2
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
    if sqlx::query("UPDATE scarlett_dataset_items SET input='null'::jsonb,\"groundTruth\"=NULL,\"expectedTrajectory\"=NULL,\"toolMocks\"=NULL,\"unmockedToolPolicy\"=NULL,\"scorerIds\"=NULL,\"requestContext\"=NULL,metadata=CASE WHEN metadata->>'__purged'='true' THEN metadata ELSE jsonb_build_object('__purged',true,'purgedAt',to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')) END,source=NULL WHERE id=$1 AND \"datasetId\"=$2")
        .bind(item_id).bind(dataset_id).execute(&mut *transaction).await.is_err()
        || sqlx::query("UPDATE scarlett_experiment_results SET input='null'::jsonb,output=NULL,\"groundTruth\"=NULL,error=NULL,\"toolMockReport\"=NULL,tags=NULL,comment=NULL,metadata=CASE WHEN metadata->>'__purged'='true' THEN metadata ELSE jsonb_build_object('__purged',true,'purgedAt',to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')) END WHERE \"itemId\"=$1 AND \"experimentId\" IN (SELECT id FROM scarlett_experiments WHERE \"datasetId\"=$2)")
        .bind(item_id).bind(dataset_id).execute(&mut *transaction).await.is_err()
        || sqlx::query(r#"UPDATE scarlett_dataset_run_jobs SET input='null'::jsonb,"groundTruth"=NULL,metadata=CASE WHEN metadata->>'__purged'='true' THEN metadata ELSE jsonb_build_object('__purged',true,'purgedAt',to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) END,"requestContext"=NULL WHERE "datasetId"=$2 AND "itemId"=$1"#)
            .bind(item_id).bind(dataset_id).execute(&mut *transaction).await.is_err()
        || targeted_scoring::discard(&mut transaction, Some(dataset_id), None, Some(item_id)).await.is_err()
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
        sqlx::query_scalar::<_, i32>("SELECT 1 FROM scarlett_datasets WHERE id=$1 FOR UPDATE")
            .bind(dataset_id)
            .fetch_optional(&mut **transaction)
            .await?
            .is_some(),
    )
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
        "SELECT EXISTS(SELECT 1 FROM scarlett_dataset_items WHERE id=$1 AND \"datasetId\"=$2)",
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
    if !matches!(dataset_exists(pool, dataset_id).await, Ok(true)) {
        return dataset_not_found(headers);
    }
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value)
        .max(0);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(10);
    let offset = page.saturating_mul(per_page);
    match sqlx::query_as::<_, (Value, i64)>("SELECT COALESCE(jsonb_agg(to_jsonb(v)-'createdAtZ' ORDER BY v.version DESC),'[]'::jsonb),(SELECT count(*) FROM scarlett_dataset_versions WHERE \"datasetId\"=$1) FROM (SELECT * FROM scarlett_dataset_versions WHERE \"datasetId\"=$1 ORDER BY version DESC LIMIT $2 OFFSET $3) v").bind(dataset_id).bind(per_page).bind(offset).fetch_one(pool).await {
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
    if !matches!(dataset_exists(pool, dataset_id).await, Ok(true)) {
        return dataset_not_found(headers);
    }
    let item_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_dataset_items WHERE id=$1 AND \"datasetId\"=$2)",
    )
    .bind(item_id)
    .bind(dataset_id)
    .fetch_one(pool)
    .await;
    match item_exists {
        Ok(true) => {}
        Ok(false) => {
            return native_json(StatusCode::OK, json!({"history":[]}), headers);
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error listing item history"}),
                headers,
            );
        }
    }
    match sqlx::query_scalar::<_, Value>("SELECT COALESCE(jsonb_agg((CASE WHEN i.metadata->>'__purged'='true' THEN (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'input',i.input,'groundTruth',i.\"groundTruth\",'expectedTrajectory',i.\"expectedTrajectory\",'toolMocks',i.\"toolMocks\",'unmockedToolPolicy',i.\"unmockedToolPolicy\",'scorerIds',i.\"scorerIds\",'requestContext',i.\"requestContext\",'source',i.source,'validTo',i.\"validTo\",'isDeleted',i.\"isDeleted\") ELSE (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'validTo',i.\"validTo\",'isDeleted',i.\"isDeleted\") END) ORDER BY i.\"datasetVersion\" DESC),'[]'::jsonb) FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2").bind(item_id).bind(dataset_id).fetch_one(pool).await {
        Ok(mut history) => {
            if let Some(history) = history.as_array_mut() {
                for item in history {
                    redact_item_ownership(item);
                    if let Some(item) = item.as_object_mut() {
                        item.remove("externalId");
                    }
                }
            }
            native_json(StatusCode::OK, json!({"history":history}), headers)
        }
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
    if !matches!(dataset_exists(pool, dataset_id).await, Ok(true)) { return dataset_not_found(headers); }
    match sqlx::query_scalar::<_, Value>("SELECT (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"datasetVersion\"<=$3 AND (i.\"validTo\" IS NULL OR i.\"validTo\">$3) AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).bind(version).fetch_optional(pool).await {
        Ok(Some(mut item)) => {
            redact_item_ownership(&mut item);
            native_json(StatusCode::OK, item, headers)
        }
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item {item_id} not found at version {version}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting item version"}), headers),
    }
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
    let Some(item_ids) = ids.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid input","issues":[{"field":"itemIds","message":"Expected string item IDs"}]}),
            &headers,
        );
    };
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
    if !matches!(lock_dataset(&mut transaction, dataset_id).await, Ok(true)) {
        transaction.rollback().await.ok();
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Dataset not found: {dataset_id}")}),
            &headers,
        );
    }
    let active = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
        SELECT 1 FROM scarlett_dataset_run_jobs
        WHERE "datasetId"=$1 AND "itemId"=ANY($2) AND status IN ('pending','running')
    )"#,
    )
    .bind(dataset_id)
    .bind(&item_ids)
    .fetch_one(&mut *transaction)
    .await;
    match active {
        Ok(true) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::CONFLICT,
                json!({"error":"One or more items are pinned by active managed experiments"}),
                &headers,
            );
        }
        Ok(false) => {}
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error bulk deleting items"}),
                &headers,
            );
        }
    }
    let deleted_count = match record_deletions(transaction, dataset_id, &item_ids).await {
        Ok(deleted_count) => deleted_count,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error bulk deleting items"}),
                &headers,
            );
        }
    };
    native_json(
        StatusCode::OK,
        json!({"success":true,"deletedCount":deleted_count}),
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

use scarlett_core::domain::js_text::json_type as json_type_name;

#[cfg(test)]
#[path = "factory-scarlett-api-datasets-tests.rs"]
mod tests;
