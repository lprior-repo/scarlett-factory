//! Native PostgreSQL-backed handlers for the dataset HTTP surface.
//! Installed handler references: `@mastra/server/dist/server/handlers/datasets.js:85-124,259-349`;
//! schema reference: `@mastra/core/dist/constants-CFWgIaqA.js:2774-2930`.
//! Installed version/history/batch routes: `@mastra/server/dist/server/handlers/datasets.js:979-1125`;
//! experiment routes: `@mastra/server/dist/server/handlers/datasets.js:468-555,591-705,795-815,871-909`;
//! storage implementations: `@mastra/pg/dist/index.js:7388-7419,7514-7575,7846-7877,8078-8174,8540-8559`.
use super::*;
use axum::{Extension, extract::State, http::Method, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};

const BODY_LIMIT: usize = 4_718_592;
const DATASET_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_datasets (id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, metadata JSONB, \"inputSchema\" JSONB, \"groundTruthSchema\" JSONB, \"requestContextSchema\" JSONB, tags JSONB, \"targetType\" TEXT, \"targetIds\" JSONB, \"scorerIds\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"candidateKey\" TEXT, \"candidateId\" TEXT, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL)";
const ITEMS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_dataset_items (id TEXT NOT NULL, \"datasetId\" TEXT NOT NULL, \"datasetVersion\" INTEGER NOT NULL, \"externalId\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"validTo\" INTEGER, \"isDeleted\" BOOLEAN NOT NULL DEFAULT FALSE, input JSONB NOT NULL, \"groundTruth\" JSONB, \"requestContext\" JSONB, metadata JSONB, source JSONB, \"expectedTrajectory\" JSONB, \"toolMocks\" JSONB, \"unmockedToolPolicy\" TEXT, \"scorerIds\" JSONB, \"createdAt\" TIMESTAMPTZ NOT NULL, \"updatedAt\" TIMESTAMPTZ NOT NULL, PRIMARY KEY (id, \"datasetVersion\"))";
const VERSIONS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_dataset_versions (id TEXT PRIMARY KEY, \"datasetId\" TEXT NOT NULL, version INTEGER NOT NULL, \"createdAt\" TIMESTAMPTZ NOT NULL, \"createdAtZ\" TIMESTAMP)";
const EXPERIMENTS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_experiments (id TEXT PRIMARY KEY, name TEXT, description TEXT, metadata JSONB, provenance JSONB, \"runnerAttestation\" JSONB, \"experimentSetId\" TEXT, \"comparisonId\" TEXT, \"variantId\" TEXT, \"trialIndex\" INTEGER, \"datasetId\" TEXT, \"datasetVersion\" INTEGER, \"targetType\" TEXT, \"targetId\" TEXT, \"scorerIds\" JSONB, \"scorerVersions\" JSONB, status TEXT NOT NULL, \"totalItems\" INTEGER NOT NULL, \"succeededCount\" INTEGER NOT NULL, \"failedCount\" INTEGER NOT NULL, \"skippedCount\" INTEGER NOT NULL DEFAULT 0, \"startedAt\" TIMESTAMP, \"completedAt\" TIMESTAMP, \"agentVersion\" TEXT, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP, \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMP)";
const EXPERIMENT_RESULTS_DDL: &str = "CREATE TABLE IF NOT EXISTS mastra_experiment_results (id TEXT PRIMARY KEY, \"experimentId\" TEXT NOT NULL, \"itemId\" TEXT NOT NULL, \"itemDatasetVersion\" INTEGER, input JSONB NOT NULL, output JSONB, \"groundTruth\" JSONB, metadata JSONB, error JSONB, \"startedAt\" TIMESTAMP NOT NULL, \"startedAtZ\" TIMESTAMP, \"completedAt\" TIMESTAMP NOT NULL, \"completedAtZ\" TIMESTAMP, \"retryCount\" INTEGER NOT NULL, attempt INTEGER, \"traceId\" TEXT, status TEXT, tags JSONB, comment TEXT, \"toolMockReport\" JSONB, \"organizationId\" TEXT, \"projectId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMP)";

async fn ready(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(DATASET_DDL).execute(pool).await?;
    sqlx::raw_sql(ITEMS_DDL).execute(pool).await?;
    sqlx::raw_sql(VERSIONS_DDL).execute(pool).await?;
    sqlx::raw_sql(EXPERIMENTS_DDL).execute(pool).await?;
    sqlx::raw_sql(EXPERIMENT_RESULTS_DDL).execute(pool).await?;
    Ok(())
}

fn json_field(value: &Value, name: &str) -> Option<String> {
    value
        .get(name)
        .filter(|field| !field.is_null())
        .and_then(|field| serde_json::to_string(field).ok())
}

async fn parse_body(request: Request) -> Result<(HeaderMap, Value), Response> {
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
        return original::proxy(State(original), request).await;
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
    match (method, segments.as_slice()) {
        (Method::GET, []) => list_datasets(&storage.pool, request.headers(), &query).await,
        (Method::GET, [id]) => dataset(&storage.pool, request.headers(), id).await,
        (Method::POST, []) => create_dataset(&storage.pool, request).await,
        (Method::PATCH, [id]) => update_dataset(&storage.pool, request, id).await,
        (Method::DELETE, [id]) => delete_dataset(&storage.pool, request.headers(), id).await,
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
            generate_dataset_items(State(original), &storage.pool, request, dataset_id).await
        }
        (Method::POST, ["cluster-failures"]) => cluster_failures(State(original), request).await,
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
            delete_experiment(&storage.pool, request.headers(), dataset_id, experiment_id).await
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
        _ => original::proxy(State(original), request).await,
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

async fn delete_dataset(pool: &PgPool, headers: &HeaderMap, id: &str) -> Response {
    match sqlx::query("DELETE FROM mastra_datasets WHERE id=$1 RETURNING id")
        .bind(id)
        .fetch_optional(pool)
        .await
    {
        Ok(Some(_)) => native_json(StatusCode::OK, json!({"success":true}), headers),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting dataset"}),
            headers,
        ),
    }
}

async fn add_item(pool: &PgPool, request: Request, dataset_id: &str) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let Some(input) = json_field(&value, "input") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"input is required"}),
            &headers,
        );
    };
    let version = match sqlx::query_scalar::<_,i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version").bind(dataset_id).fetch_optional(pool).await {
        Ok(Some(version)) => version, Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers), Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error adding item to dataset"}), &headers),
    };
    let request_context = match json_field(&value, "requestContext") {
        Some(value) => value,
        None => "{\"factoryInteractive\":true,\"mastra__messageAuthor\":{\"id\":\"local\",\"name\":\"Local user\"},\"user\":{\"id\":\"local\",\"name\":\"Local user\",\"organizationId\":\"local\",\"organizationMembershipIds\":[\"local\"]}}".to_owned(),
    };
    let result = sqlx::query("INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING (jsonb_strip_nulls(to_jsonb(mastra_dataset_items)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\"))")
        .bind(dataset_id).bind(version).bind(value.get("externalId").and_then(Value::as_str)).bind(input).bind(json_field(&value,"groundTruth")).bind(request_context).bind(json_field(&value,"metadata")).bind(json_field(&value,"source")).bind(json_field(&value,"expectedTrajectory")).bind(json_field(&value,"toolMocks")).bind(value.get("unmockedToolPolicy").and_then(Value::as_str)).bind(json_field(&value,"scorerIds")).fetch_one(pool).await;
    match result {
        Ok(row) => {
            let version_result = sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())").bind(dataset_id).bind(version).execute(pool).await;
            if version_result.is_err() {
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error adding item to dataset"}),
                    &headers,
                )
            } else {
                native_json(StatusCode::OK, row.get::<Value, _>(0), &headers)
            }
        }
        Err(_) => native_json(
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
    let existing = sqlx::query_scalar::<_, Value>("SELECT jsonb_strip_nulls(to_jsonb(i)) FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\" IS NULL AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1 FOR UPDATE")
        .bind(item_id).bind(dataset_id).fetch_optional(&mut *transaction).await;
    if !matches!(existing, Ok(Some(_))) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item not found: {item_id}")}),
            &headers,
        );
    }
    let version = match sqlx::query_scalar::<_, i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version")
        .bind(dataset_id).fetch_optional(&mut *transaction).await {
        Ok(Some(version)) => version,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers),
    };
    if sqlx::query("UPDATE mastra_dataset_items SET \"validTo\"=$3 WHERE id=$1 AND \"datasetId\"=$2 AND \"validTo\" IS NULL AND NOT \"isDeleted\"")
        .bind(item_id).bind(dataset_id).bind(version).execute(&mut *transaction).await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error updating dataset item"}), &headers);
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
    let history_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2)",
    )
    .bind(item_id)
    .bind(dataset_id)
    .fetch_one(&mut *transaction)
    .await;
    if !matches!(history_exists, Ok(true)) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Item not found: {item_id}")}),
            headers,
        );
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
            json!({"error":format!("Dataset not found: {dataset_id}")}),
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
            json!({"error":format!("Dataset not found: {dataset_id}")}),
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
            json!({"error":"Invalid dataset version"}),
            headers,
        );
    };
    match sqlx::query_scalar::<_, Value>("SELECT jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"datasetVersion\"<=$3 AND (i.\"validTo\" IS NULL OR i.\"validTo\">$3) AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).bind(version).fetch_optional(pool).await {
        Ok(Some(item)) => native_json(StatusCode::OK, item, headers),
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item {item_id} not found at version {version}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting item version"}), headers),
    }
}

async fn insert_item(
    pool: &PgPool,
    dataset_id: &str,
    version: i32,
    item: &Value,
) -> Result<Value, sqlx::Error> {
    let Some(input) = json_field(item, "input") else {
        return Ok(json!({"error":"input is required"}));
    };
    let request_context = json_field(item, "requestContext");
    sqlx::query_scalar::<_, Value>("INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING jsonb_strip_nulls(to_jsonb(mastra_dataset_items)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\")")
        .bind(dataset_id).bind(version).bind(item.get("externalId").and_then(Value::as_str)).bind(input).bind(json_field(item,"groundTruth")).bind(request_context).bind(json_field(item,"metadata")).bind(json_field(item,"source")).bind(json_field(item,"expectedTrajectory")).bind(json_field(item,"toolMocks")).bind(item.get("unmockedToolPolicy").and_then(Value::as_str)).bind(json_field(item,"scorerIds")).fetch_one(pool).await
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
    let version = match sqlx::query_scalar::<_, i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version").bind(dataset_id).fetch_optional(pool).await {
        Ok(Some(version)) => version,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error batch inserting items"}), &headers),
    };
    let mut added = Vec::with_capacity(items.len());
    for item in items {
        match insert_item(pool, dataset_id, version, item).await {
            Ok(result) if result.get("error").is_none() => added.push(result),
            Ok(_) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"input is required"}),
                    &headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error batch inserting items"}),
                    &headers,
                );
            }
        }
    }
    if sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())").bind(dataset_id).bind(version).execute(pool).await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error batch inserting items"}), &headers);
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
    let version = match sqlx::query_scalar::<_, i32>("UPDATE mastra_datasets SET version=version+1,\"updatedAt\"=now() WHERE id=$1 RETURNING version").bind(dataset_id).fetch_optional(pool).await {
        Ok(Some(version)) => version,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Dataset not found: {dataset_id}")}), &headers),
        Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error bulk deleting items"}), &headers),
    };
    if sqlx::query("UPDATE mastra_dataset_items SET \"validTo\"=$3 WHERE \"datasetId\"=$1 AND id=ANY($2) AND \"validTo\" IS NULL AND NOT \"isDeleted\"").bind(dataset_id).bind(&item_ids).bind(version).execute(pool).await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error bulk deleting items"}), &headers);
    }
    if sqlx::query("INSERT INTO mastra_dataset_versions(id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") VALUES(gen_random_uuid()::text,$1,$2,now(),now())").bind(dataset_id).bind(version).execute(pool).await.is_err() {
        return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error bulk deleting items"}), &headers);
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"deletedCount":ids.len()}),
        &headers,
    )
}

async fn create_experiment(
    original: State<Original>,
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => value,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let dataset = sqlx::query_as::<_, (i32, Option<String>, Option<String>)>(
        "SELECT version,\"organizationId\",\"projectId\" FROM mastra_datasets WHERE id=$1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await;
    let (current_version, organization_id, project_id) = match dataset {
        Ok(Some(dataset)) => dataset,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                &headers,
            );
        }
    };
    let start_requested = value.get("start").and_then(Value::as_bool) != Some(false);
    let target_type = value.get("targetType").and_then(Value::as_str);
    let target_id = value.get("targetId").and_then(Value::as_str);
    if value
        .get("targetType")
        .is_some_and(|target| !target.is_string())
        || value
            .get("targetId")
            .is_some_and(|target| !target.is_string())
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    }
    if start_requested
        && (target_type.is_none_or(str::is_empty) || target_id.is_none_or(str::is_empty))
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"targetType and targetId are required to start an experiment"}),
            &headers,
        );
    }
    if start_requested && value.get("agentModel").is_some() && target_type != Some("agent") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"agentModel is only supported for agent targets (targetType: \"agent\")"}),
            &headers,
        );
    }
    if start_requested {
        let version = value
            .get("version")
            .and_then(Value::as_i64)
            .map_or(current_version, |version| version as i32);
        let item_count = match sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"datasetVersion\"<=$2 AND (\"validTo\" IS NULL OR \"validTo\">$2) AND NOT \"isDeleted\"",
        )
        .bind(dataset_id)
        .bind(version)
        .fetch_one(pool)
        .await
        {
            Ok(count) => count,
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error triggering experiment"}), &headers),
        };
        if item_count == 0 {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":format!("Cannot run experiment: dataset \"{dataset_id}\" has no items at version {version}")}),
                &headers,
            );
        }
    }
    let targets_specified = target_type.is_some() || target_id.is_some();
    let scorers_specified = value
        .get("scorerIds")
        .is_some_and(|scorers| !scorers.as_array().is_some_and(Vec::is_empty));
    if targets_specified != target_type.is_some() || target_type.is_some() != target_id.is_some() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("targetType and targetId must be provided together (got targetType: {}, targetId: {})", target_type.map_or("none", |target_type| target_type), target_id.map_or("none", |target_id| target_id))}),
            &headers,
        );
    }
    if scorers_specified && !targets_specified {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"scorers require a target: without a target Mastra never executes or scores items; submit flat scores via submitExperimentResult instead"}),
            &headers,
        );
    }
    if start_requested || targets_specified || scorers_specified {
        return original::proxy(
            original,
            Request::from_parts(parts, axum::body::Body::from(bytes)),
        )
        .await;
    }
    let id = value.get("id").and_then(Value::as_str);
    if let Some(id) = id {
        let existing = sqlx::query_as::<
            _,
            (
                Option<String>,
                Option<String>,
                Option<String>,
                String,
                i32,
                Option<i32>,
                Option<String>,
            ),
        >(
            "SELECT \"datasetId\",\"targetType\",\"targetId\",status,\"totalItems\",\"datasetVersion\",CASE WHEN \"startedAt\" IS NULL THEN NULL ELSE to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') END FROM mastra_experiments WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(pool)
        .await;
        match existing {
            Ok(Some((
                Some(existing_dataset_id),
                existing_target_type,
                existing_target_id,
                existing_status,
                total_items,
                dataset_version,
                started_at,
            ))) if existing_dataset_id == dataset_id
                && existing_target_type.is_none()
                && existing_target_id.is_none() =>
            {
                let (status, started_at) = if existing_status == "pending" {
                    match sqlx::query_scalar::<_, String>(
                        "UPDATE mastra_experiments SET status='running',\"startedAt\"=now(),\"startedAtZ\"=now(),\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1 RETURNING to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
                    )
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    {
                        Ok(started_at) => ("running", Some(started_at)),
                        Err(_) => {
                            return native_json(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({"error":"Error creating experiment"}),
                                &headers,
                            );
                        }
                    }
                } else {
                    (existing_status.as_str(), started_at)
                };
                return native_json(
                    StatusCode::OK,
                    json!({
                        "experimentId":id,
                        "status":status,
                        "totalItems":total_items,
                        "datasetVersion":dataset_version.map_or(current_version, |version| version),
                        "succeededCount":0,
                        "failedCount":0,
                        "startedAt":started_at,
                        "completedAt":null,
                        "results":[]
                    }),
                    &headers,
                );
            }
            Ok(Some(_)) => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":format!("Experiment id {id} already exists and does not match this experiment's dataset or target")}),
                    &headers,
                );
            }
            Ok(None) => {}
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error creating experiment"}),
                    &headers,
                );
            }
        }
    }
    let version = value
        .get("version")
        .and_then(Value::as_i64)
        .map_or(current_version, |version| version as i32);
    let item_count = match sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"datasetVersion\"<=$2 AND (\"validTo\" IS NULL OR \"validTo\">$2) AND NOT \"isDeleted\"",
    )
    .bind(dataset_id)
    .bind(version)
    .fetch_one(pool)
    .await
    {
        Ok(count) => count,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                &headers,
            );
        }
    };
    if item_count == 0 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Cannot create experiment: dataset \"{dataset_id}\" has no items at version {version}")}),
            &headers,
        );
    }
    let result = sqlx::query_as::<_, (String, String)>(
        "INSERT INTO mastra_experiments(id,name,description,metadata,provenance,\"experimentSetId\",\"comparisonId\",\"variantId\",\"trialIndex\",\"datasetId\",\"datasetVersion\",\"targetType\",\"targetId\",\"scorerIds\",status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"startedAt\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4::jsonb,$5::jsonb,$6,$7,$8,$9::integer,$10,$11::integer,$12,$13,$14::jsonb,'running',$15::integer,0,0,0,now(),$16,$17,now(),now()) RETURNING id,to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
    )
    .bind(id)
    .bind(value.get("name").and_then(Value::as_str))
    .bind(value.get("description").and_then(Value::as_str))
    .bind(json_field(&value, "metadata"))
    .bind(json_field(&value, "provenance"))
    .bind(value.pointer("/grouping/experimentSetId").and_then(Value::as_str))
    .bind(value.pointer("/grouping/comparisonId").and_then(Value::as_str))
    .bind(value.pointer("/grouping/variantId").and_then(Value::as_str))
    .bind(value.pointer("/grouping/trialIndex").and_then(Value::as_i64))
    .bind(dataset_id)
    .bind(version)
    .bind(value.get("targetType").and_then(Value::as_str))
    .bind(value.get("targetId").and_then(Value::as_str))
    .bind(value.get("scorerIds").and_then(|scorers| (!scorers.is_null()).then(|| scorers.to_string())))
    .bind(item_count)
    .bind(organization_id)
    .bind(project_id)
    .fetch_one(pool)
    .await;
    match result {
        Ok((experiment_id, started_at)) => native_json(
            StatusCode::OK,
            json!({
                "experimentId":experiment_id,
                "status":"running",
                "totalItems":item_count,
                "datasetVersion":version,
                "succeededCount":0,
                "failedCount":0,
                "startedAt":started_at,
                "completedAt":null,
                "results":[]
            }),
            &headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating experiment"}),
            &headers,
        ),
    }
}
async fn list_experiment_results(
    pool: &PgPool,
    headers: &HeaderMap,
    query: &str,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    if !matches!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2)"
        )
        .bind(experiment_id)
        .bind(dataset_id)
        .fetch_one(pool)
        .await,
        Ok(true)
    ) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")}),
            headers,
        );
    }
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(10, |value| value);
    let per_page = per_page.max(1);
    let offset = page.saturating_mul(per_page);
    let total = match sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mastra_experiment_results WHERE \"experimentId\"=$1",
    )
    .bind(experiment_id)
    .fetch_one(pool)
    .await
    {
        Ok(total) => total,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error listing experiment results"}),
                headers,
            );
        }
    };
    let results = if total == 0 {
        Ok(json!([]))
    } else {
        sqlx::query_scalar::<_, Value>(
            "SELECT COALESCE(jsonb_agg(((to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt') || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',NULL)) ORDER BY r.\"startedAt\" ASC,r.id ASC),'[]'::jsonb) FROM (SELECT * FROM mastra_experiment_results WHERE \"experimentId\"=$1 ORDER BY \"startedAt\" ASC,id ASC LIMIT $2 OFFSET $3) r",
        )
        .bind(experiment_id)
        .bind(per_page)
        .bind(offset)
        .fetch_one(pool)
        .await
        .map_err(|_| ())
    };
    match results {
        Ok(results) => native_json(
            StatusCode::OK,
            json!({"results":results,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),
            headers,
        ),
        Err(()) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing experiment results"}),
            headers,
        ),
    }
}
async fn get_dataset_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    match sqlx::query_scalar::<_, Value>(
        "SELECT (to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata') || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END FROM mastra_experiments e WHERE id=$1 AND \"datasetId\"=$2",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(experiment)) => native_json(StatusCode::OK, experiment, headers),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error getting experiment"}),
            headers,
        ),
    }
}
async fn experiments(
    pool: &PgPool,
    method: Method,
    path: &str,
    query: &str,
    headers: &HeaderMap,
) -> Response {
    let segments: Vec<&str> = path
        .trim_start_matches("/api/experiments")
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if method == Method::GET && segments.is_empty() {
        return list_experiments(pool, headers, query, None, 10).await;
    }
    if method == Method::GET && segments == ["review-summary"] {
        return match sqlx::query_scalar::<_, Value>("SELECT COALESCE(jsonb_agg(jsonb_build_object('experimentId',\"experimentId\",'total',total,'needsReview',\"needsReview\",'reviewed',reviewed,'complete',complete)),'[]'::jsonb) FROM (SELECT \"experimentId\",COUNT(*)::int total,SUM(CASE WHEN status='needs-review' THEN 1 ELSE 0 END)::int \"needsReview\",SUM(CASE WHEN status='reviewed' THEN 1 ELSE 0 END)::int reviewed,SUM(CASE WHEN status='complete' THEN 1 ELSE 0 END)::int complete FROM mastra_experiment_results GROUP BY \"experimentId\") r").fetch_one(pool).await {
            Ok(counts) => native_json(StatusCode::OK, json!({"counts":counts}), headers),
            Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting review summary"}), headers),
        };
    }
    if method == Method::GET && segments.len() == 1 {
        let id = segments[0];
        return match sqlx::query_scalar::<_, Value>("SELECT (to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata') || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END FROM mastra_experiments e WHERE id=$1").bind(id).fetch_optional(pool).await {
            Ok(Some(experiment)) => native_json(StatusCode::OK, experiment, headers),
            Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Experiment not found: {id}")}), headers),
            Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting experiment"}), headers),
        };
    }
    native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers)
}

async fn list_experiments(
    pool: &PgPool,
    headers: &HeaderMap,
    query: &str,
    dataset_id: Option<&str>,
    default_per_page: i64,
) -> Response {
    if let Some(dataset_id) = dataset_id
        && !matches!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)"
            )
            .bind(dataset_id)
            .fetch_one(pool)
            .await,
            Ok(true)
        )
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Dataset not found: {dataset_id}")}),
            headers,
        );
    }
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value)
        .max(0);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(default_per_page, |value| value)
        .max(1);
    let offset = page.saturating_mul(per_page);
    let sql = if dataset_id.is_some() {
        "SELECT COALESCE(jsonb_agg(((to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata') || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END) ORDER BY e.\"createdAt\" DESC,e.id ASC),'[]'::jsonb),(SELECT count(*) FROM mastra_experiments WHERE \"datasetId\"=$1) FROM (SELECT * FROM mastra_experiments WHERE \"datasetId\"=$1 ORDER BY \"createdAt\" DESC,id ASC LIMIT $2 OFFSET $3) e"
    } else {
        "SELECT COALESCE(jsonb_agg(((to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata') || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END) ORDER BY e.\"createdAt\" DESC,e.id ASC),'[]'::jsonb),(SELECT count(*) FROM mastra_experiments) FROM (SELECT * FROM mastra_experiments ORDER BY \"createdAt\" DESC,id ASC LIMIT $1 OFFSET $2) e"
    };
    let result = if let Some(dataset_id) = dataset_id {
        sqlx::query_as::<_, (Value, i64)>(sql)
            .bind(dataset_id)
            .bind(per_page)
            .bind(offset)
            .fetch_one(pool)
            .await
    } else {
        sqlx::query_as::<_, (Value, i64)>(sql)
            .bind(per_page)
            .bind(offset)
            .fetch_one(pool)
            .await
    };
    match result {
        Ok((experiments, total)) => native_json(
            StatusCode::OK,
            json!({"experiments":experiments,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing experiments"}),
            headers,
        ),
    }
}

async fn update_experiment(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let result = sqlx::query("UPDATE mastra_experiments SET name=COALESCE($3,name),description=COALESCE($4,description),metadata=COALESCE($5::jsonb,metadata),\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1 AND \"datasetId\"=$2")
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(value.get("name").and_then(Value::as_str))
        .bind(value.get("description").and_then(Value::as_str))
        .bind(json_field(&value, "metadata"))
        .execute(pool)
        .await;
    match result {
        Ok(updated) if updated.rows_affected() > 0 => {
            get_dataset_experiment(pool, &headers, dataset_id, experiment_id).await
        }
        Ok(_) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")}),
            &headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error updating experiment"}),
            &headers,
        ),
    }
}

async fn delete_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error deleting experiment"}),
                headers,
            );
        }
    };
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2)",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_one(&mut *transaction)
    .await;
    if !matches!(exists, Ok(true)) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")}),
            headers,
        );
    }
    if sqlx::query("DELETE FROM mastra_experiment_results WHERE \"experimentId\"=$1")
        .bind(experiment_id)
        .execute(&mut *transaction)
        .await
        .is_err()
        || sqlx::query("DELETE FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2")
            .bind(experiment_id)
            .bind(dataset_id)
            .execute(&mut *transaction)
            .await
            .is_err()
        || transaction.commit().await.is_err()
    {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting experiment"}),
            headers,
        );
    }
    native_json(StatusCode::OK, json!({"success":true}), headers)
}

async fn submit_result(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let (headers, body) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let Some(item_id) = body.get("itemId").and_then(Value::as_str) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    };
    let experiment = sqlx::query_as::<_, (Option<String>, Option<String>, String, Option<i32>, i32, Option<String>, Option<String>)>(
        "SELECT \"targetType\",\"targetId\",status,\"datasetVersion\",\"totalItems\",\"organizationId\",\"projectId\" FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(pool)
    .await;
    let (target_type, target_id, status, dataset_version, _, organization_id, project_id) =
        match experiment {
            Ok(Some(experiment)) => experiment,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Experiment not found: {experiment_id}")}),
                    &headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error submitting experiment result"}),
                    &headers,
                );
            }
        };
    if let Some(target_type) = target_type {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Experiment {experiment_id} has a target ({target_type} \"{}\"); results are produced by Mastra, not ingested. Use runExperimentItem instead.", target_id.as_deref().map_or("undefined", |target_id| target_id))}),
            &headers,
        );
    }
    if status == "completed" || status == "failed" {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":format!("Experiment {experiment_id} is already {status}; no further results can be submitted")}),
            &headers,
        );
    }
    let item = sqlx::query_as::<_, (Value, Option<Value>, Option<Value>)>(
        "SELECT input,\"groundTruth\",metadata FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND \"datasetVersion\"<=COALESCE($3,\"datasetVersion\") AND (\"validTo\" IS NULL OR \"validTo\">COALESCE($3,\"datasetVersion\")) AND NOT \"isDeleted\" ORDER BY \"datasetVersion\" DESC LIMIT 1",
    )
    .bind(item_id)
    .bind(dataset_id)
    .bind(dataset_version)
    .fetch_optional(pool)
    .await;
    let (item_input, item_ground_truth, item_metadata) = match item {
        Ok(Some(item)) => item,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Item {item_id} not found in dataset {dataset_id} at version {}", dataset_version.map_or("undefined".to_owned(), |version| version.to_string()))}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error submitting experiment result"}),
                &headers,
            );
        }
    };
    upsert_result(
        pool,
        &headers,
        &body,
        experiment_id,
        item_id,
        ExperimentResultDefaults {
            item_version: dataset_version.map_or(0, |version| version),
            organization_id,
            project_id,
            item_input,
            item_ground_truth,
            item_metadata,
        },
    )
    .await
}

struct ExperimentResultDefaults {
    item_version: i32,
    organization_id: Option<String>,
    project_id: Option<String>,
    item_input: Value,
    item_ground_truth: Option<Value>,
    item_metadata: Option<Value>,
}

async fn upsert_result(
    pool: &PgPool,
    headers: &HeaderMap,
    body: &Value,
    experiment_id: &str,
    item_id: &str,
    defaults: ExperimentResultDefaults,
) -> Response {
    let ExperimentResultDefaults {
        item_version,
        organization_id,
        project_id,
        item_input,
        item_ground_truth,
        item_metadata,
    } = defaults;
    let attempt = body
        .get("attempt")
        .and_then(Value::as_i64)
        .map_or(0, |value| value);
    let input = body
        .get("input")
        .map_or_else(|| item_input.clone(), Clone::clone);
    let ground_truth = body.get("groundTruth").map_or_else(
        || item_ground_truth.clone().map_or(Value::Null, |value| value),
        Clone::clone,
    );
    let started_at = body.get("startedAt").and_then(Value::as_str);
    let completed_at = body.get("completedAt").and_then(Value::as_str);
    let result = sqlx::query_scalar::<_, Value>(
        r#"WITH existing AS (
            SELECT id FROM mastra_experiment_results
            WHERE "experimentId"=$1 AND "itemId"=$2 AND COALESCE(attempt,0)=$3
            LIMIT 1
        ), updated AS (
            UPDATE mastra_experiment_results
            SET "itemDatasetVersion"=$4, input=$5::jsonb, output=$6::jsonb, "groundTruth"=$7::jsonb,
                metadata=$8::jsonb, error=$9::jsonb,
                "startedAt"=COALESCE($13::timestamptz,now()) AT TIME ZONE 'UTC',
                "startedAtZ"=COALESCE($13::timestamptz,now()),
                "completedAt"=COALESCE($14::timestamptz,now()) AT TIME ZONE 'UTC',
                "completedAtZ"=COALESCE($14::timestamptz,now()),
                "retryCount"=0, attempt=$3, "traceId"=$10
            WHERE id=(SELECT id FROM existing) RETURNING *
        ), inserted AS (
            INSERT INTO mastra_experiment_results(
                id,"experimentId","itemId","itemDatasetVersion",input,output,"groundTruth",metadata,error,
                "startedAt","startedAtZ","completedAt","completedAtZ","retryCount",attempt,"traceId",
                "organizationId","projectId","createdAt","createdAtZ"
            )
            SELECT gen_random_uuid()::text,$1,$2,$4,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,
                COALESCE($13::timestamptz,now()) AT TIME ZONE 'UTC',COALESCE($13::timestamptz,now()),
                COALESCE($14::timestamptz,now()) AT TIME ZONE 'UTC',COALESCE($14::timestamptz,now()),
                0,$3,$10,$11,$12,now(),now()
            WHERE NOT EXISTS(SELECT 1 FROM existing) RETURNING *
        )
        SELECT (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt')
            || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',NULL)
        FROM (SELECT * FROM updated UNION ALL SELECT * FROM inserted) r"#,
    )
        .bind(experiment_id)
        .bind(item_id)
        .bind(attempt)
        .bind(item_version)
        .bind(input.to_string())
        .bind(body.get("output").and_then(|value| (!value.is_null()).then(|| value.to_string())))
        .bind((!ground_truth.is_null()).then(|| ground_truth.to_string()))
        .bind(item_metadata.map(|value| value.to_string()))
        .bind(body.get("error").and_then(|value| (!value.is_null()).then(|| value.to_string())))
        .bind(body.get("traceId").and_then(Value::as_str))
        .bind(organization_id)
        .bind(project_id)
        .bind(started_at)
        .bind(completed_at)
        .fetch_one(pool)
        .await;
    match result {
        Ok(result) => native_json(StatusCode::OK, result, headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error submitting experiment result"}),
            headers,
        ),
    }
}

async fn finalize_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let result = sqlx::query("WITH item_outcomes AS (SELECT \"itemId\",bool_or(error IS NULL) AS succeeded FROM mastra_experiment_results WHERE \"experimentId\"=$1 GROUP BY \"itemId\"), counts AS (SELECT count(*) FILTER (WHERE succeeded)::integer AS succeeded,count(*) FILTER (WHERE NOT succeeded)::integer AS failed,count(*)::integer AS recorded FROM item_outcomes) UPDATE mastra_experiments e SET status='completed',\"succeededCount\"=counts.succeeded,\"failedCount\"=counts.failed,\"skippedCount\"=GREATEST(0,e.\"totalItems\"-counts.recorded),\"completedAt\"=now(),\"updatedAt\"=now(),\"updatedAtZ\"=now() FROM counts WHERE e.id=$1 AND e.\"datasetId\"=$2 AND e.status NOT IN ('completed','failed')")
        .bind(experiment_id)
        .bind(dataset_id)
        .execute(pool)
        .await;
    if result.is_err() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error finalizing experiment"}),
            headers,
        );
    }
    get_dataset_experiment(pool, headers, dataset_id, experiment_id).await
}

async fn update_experiment_result(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
) -> Response {
    let (headers, patch) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if patch.get("status").is_some_and(|status| {
        !matches!(
            status.as_str(),
            Some("needs-review" | "reviewed" | "complete")
        )
    }) || patch.get("tags").is_some_and(|tags| {
        !tags
            .as_array()
            .is_some_and(|values| values.iter().all(Value::is_string))
    }) || patch
        .get("comment")
        .is_some_and(|comment| !comment.is_string())
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    }
    let target_type = match sqlx::query_scalar::<_, Option<String>>(
        "SELECT \"targetType\" FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(target_type)) => target_type,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {experiment_id}")}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating experiment result"}),
                &headers,
            );
        }
    };
    let result = sqlx::query_scalar::<_, Value>("UPDATE mastra_experiment_results r SET status=CASE WHEN $4 THEN $5 ELSE r.status END,tags=CASE WHEN $6 THEN $7::jsonb ELSE r.tags END,comment=CASE WHEN $8 THEN $9 ELSE r.comment END WHERE r.id=$1 AND r.\"experimentId\"=$2 AND EXISTS(SELECT 1 FROM mastra_experiments e WHERE e.id=$2 AND e.\"datasetId\"=$3) RETURNING (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt') || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',$10)")
        .bind(result_id)
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(patch.get("status").is_some())
        .bind(patch.get("status").and_then(Value::as_str))
        .bind(patch.get("tags").is_some())
        .bind(patch.get("tags").and_then(|value| (!value.is_null()).then(|| value.to_string())))
        .bind(patch.get("comment").is_some())
        .bind(patch.get("comment").and_then(Value::as_str))
        .bind(target_type)
        .fetch_optional(pool)
        .await;
    match result {
        Ok(Some(result)) => native_json(StatusCode::OK, result, &headers),
        Ok(None) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error updating experiment result"}),
            &headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error updating experiment result"}),
            &headers,
        ),
    }
}

async fn compare_experiments(pool: &PgPool, request: Request, dataset_id: &str) -> Response {
    let (headers, body) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let (submitted_ids, submitted_baseline) =
        if let Some(ids) = body.get("experimentIds").and_then(Value::as_array) {
            let Some(ids) = ids.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid request body"}),
                    &headers,
                );
            };
            (ids, body.get("baselineId").and_then(Value::as_str))
        } else if let (Some(id_a), Some(id_b)) = (
            body.get("experimentIdA").and_then(Value::as_str),
            body.get("experimentIdB").and_then(Value::as_str),
        ) {
            (vec![id_a, id_b], Some(id_a))
        } else {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        };
    if submitted_ids.len() < 2 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"experimentIds","message":"Too small: expected array to have >=2 items"}]}),
            &headers,
        );
    }
    let mut experiment_ids = Vec::new();
    for id in submitted_ids {
        if !experiment_ids.iter().any(|existing| existing == id) {
            experiment_ids.push(id.to_owned());
        }
    }
    if experiment_ids.len() < 2 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"compareExperiments requires at least 2 distinct experiment IDs."}),
            &headers,
        );
    }
    let baseline_id = submitted_baseline.map_or(experiment_ids[0].as_str(), |baseline| baseline);
    if !experiment_ids.iter().any(|id| id.as_str() == baseline_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"baselineId","message":"baselineId must be one of experimentIds"}]}),
            &headers,
        );
    }
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
        .bind(dataset_id)
        .fetch_one(pool)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error comparing experiments"}),
                &headers,
            );
        }
    }

    let scores_table_available = match sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.mastra_scorers') IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    {
        Ok(available) => available,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error comparing experiments"}),
                &headers,
            );
        }
    };
    let mut versions = HashMap::with_capacity(experiment_ids.len());
    let mut results_by_experiment = HashMap::with_capacity(experiment_ids.len());
    let mut scores_by_experiment = HashMap::with_capacity(experiment_ids.len());
    let mut item_ids = Vec::new();
    let mut seen_item_ids = HashSet::new();
    let mut all_scorer_ids = Vec::new();
    let mut seen_scorer_ids = HashSet::new();

    for experiment_id in &experiment_ids {
        let version = match sqlx::query_scalar::<_, Option<i32>>(
            "SELECT \"datasetVersion\" FROM mastra_experiments WHERE id=$1",
        )
        .bind(experiment_id)
        .fetch_optional(pool)
        .await
        {
            Ok(Some(version)) => version,
            Ok(None) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":format!("Error comparing experiments: Experiment not found: {experiment_id}")}),
                    &headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error comparing experiments"}),
                    &headers,
                );
            }
        };
        versions.insert(experiment_id.clone(), version);
        let results = match sqlx::query_as::<_, (String, Value, Option<Value>, Option<Value>)>(
            "SELECT \"itemId\",input,\"groundTruth\",output FROM mastra_experiment_results WHERE \"experimentId\"=$1 ORDER BY \"startedAt\" ASC,id ASC",
        )
        .bind(experiment_id)
        .fetch_all(pool)
        .await
        {
            Ok(results) => results,
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error comparing experiments"}), &headers),
        };
        let mut by_item = HashMap::with_capacity(results.len());
        for (item_id, input, ground_truth, output) in results {
            if seen_item_ids.insert(item_id.clone()) {
                item_ids.push(item_id.clone());
            }
            by_item.insert(item_id, (input, ground_truth, output));
        }
        results_by_experiment.insert(experiment_id.clone(), by_item);

        let score_rows = if scores_table_available {
            match sqlx::query_as::<_, (String, String, Option<f64>)>(
                "SELECT \"scorerId\",\"entityId\",score FROM public.mastra_scorers WHERE \"runId\"=$1 ORDER BY \"createdAt\" DESC",
            )
            .bind(experiment_id)
            .fetch_all(pool)
            .await
            {
                Ok(scores) => scores,
                Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error comparing experiments"}), &headers),
            }
        } else {
            Vec::new()
        };
        let mut grouped: HashMap<String, HashMap<String, Vec<Option<f64>>>> = HashMap::new();
        for (scorer_id, item_id, score) in score_rows {
            if seen_scorer_ids.insert(scorer_id.clone()) {
                all_scorer_ids.push(scorer_id.clone());
            }
            grouped
                .entry(scorer_id)
                .or_default()
                .entry(item_id)
                .or_default()
                .push(score);
        }
        let mut per_item = HashMap::new();
        for (scorer_id, items) in grouped {
            for (item_id, attempts) in items {
                let first = attempts.first().copied().flatten();
                let scores: Vec<_> = attempts.iter().filter_map(|score| *score).collect();
                let score = if scores.is_empty() {
                    first
                } else {
                    Some(scores.iter().sum::<f64>() / scores.len() as f64)
                };
                per_item
                    .entry(item_id)
                    .or_insert_with(HashMap::new)
                    .insert(scorer_id.clone(), score);
            }
        }
        scores_by_experiment.insert(experiment_id.clone(), per_item);
    }

    let mut items = Vec::with_capacity(item_ids.len());
    for item_id in item_ids {
        let mut source = None;
        let mut results = serde_json::Map::with_capacity(experiment_ids.len());
        for experiment_id in &experiment_ids {
            let result = results_by_experiment
                .get(experiment_id)
                .and_then(|by_item| by_item.get(&item_id));
            if source.is_none() {
                source = result;
            }
            if let Some((_, _, output)) = result {
                let scores = all_scorer_ids
                    .iter()
                    .map(|scorer_id| {
                        let score = scores_by_experiment
                            .get(experiment_id)
                            .and_then(|by_item| by_item.get(&item_id))
                            .and_then(|by_scorer| by_scorer.get(scorer_id))
                            .copied()
                            .flatten();
                        (
                            scorer_id.clone(),
                            score.map_or(Value::Null, |score| json!(score)),
                        )
                    })
                    .collect::<serde_json::Map<_, _>>();
                results.insert(
                    experiment_id.clone(),
                    json!({"output":output,"scores":scores}),
                );
            } else {
                results.insert(experiment_id.clone(), Value::Null);
            }
        }
        let (input, ground_truth) =
            source.map_or((Value::Null, Value::Null), |(input, ground_truth, _)| {
                (
                    input.clone(),
                    ground_truth.clone().map_or(Value::Null, |value| value),
                )
            });
        items.push(json!({
            "itemId":item_id,
            "input":input,
            "groundTruth":ground_truth,
            "results":results
        }));
    }
    native_json(
        StatusCode::OK,
        json!({"baselineId":baseline_id,"items":items}),
        &headers,
    )
}

async fn run_experiment_item(
    original: State<Original>,
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    item_id: &str,
) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let value = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) if value.is_object() => value,
            _ => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid request body"}),
                    &headers,
                );
            }
        }
    };
    if value
        .get("attempt")
        .is_some_and(|attempt| !attempt.is_number())
        || value
            .get("requestContext")
            .is_some_and(|context| !context.is_object())
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    }
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
        .bind(dataset_id)
        .fetch_one(pool)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error running experiment item"}),
                &headers,
            );
        }
    }
    let experiment = sqlx::query_as::<_, (Option<String>, String, Option<i32>)>(
        "SELECT \"targetType\",status,\"datasetVersion\" FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(pool)
    .await;
    let (target_type, status, dataset_version) = match experiment {
        Ok(Some(experiment)) => experiment,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {experiment_id}")}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error running experiment item"}),
                &headers,
            );
        }
    };
    if target_type.is_none() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Experiment {experiment_id} has no target; ingest results via submitExperimentResult instead")}),
            &headers,
        );
    }
    if status == "completed" || status == "failed" {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":format!("Experiment {experiment_id} is already {status}; no further items can be run")}),
            &headers,
        );
    }
    let item_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND \"datasetVersion\"<=COALESCE($3,\"datasetVersion\") AND (\"validTo\" IS NULL OR \"validTo\">COALESCE($3,\"datasetVersion\")) AND NOT \"isDeleted\")",
    )
    .bind(item_id)
    .bind(dataset_id)
    .bind(dataset_version)
    .fetch_one(pool)
    .await;
    match item_exists {
        Ok(true) => {}
        Ok(false) => {
            let version = dataset_version.map_or("undefined".to_owned(), |value| value.to_string());
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Item {item_id} not found in dataset {dataset_id} at version {version}")}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error running experiment item"}),
                &headers,
            );
        }
    }
    original::proxy(
        original,
        Request::from_parts(parts, axum::body::Body::from(bytes)),
    )
    .await
}

async fn generate_dataset_items(
    original: State<Original>,
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    for field in ["modelId", "prompt"] {
        if let Some(issue) = validation_issue(&value, field, "string") {
            issues.push(issue);
        }
    }
    if value.get("count").is_some_and(|count| !count.is_number())
        && let Some(issue) = validation_issue(&value, "count", "number")
    {
        issues.push(issue);
    }
    if let Some(context) = value.get("agentContext") {
        if !context.is_object() {
            issues.push(json!({"field":"agentContext","message":format!("Invalid input: expected object, received {}", json_type_name(Some(context)))}));
        } else {
            for field in ["description", "instructions"] {
                if let Some(issue) = validation_issue(context, field, "string") {
                    issues.push(
                        json!({"field":format!("agentContext.{field}"),"message":issue["message"]}),
                    );
                }
            }
            if context.get("tools").is_some_and(|tools| {
                !tools
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            }) {
                issues.push(json!({"field":"agentContext.tools","message":"Invalid input: expected array of strings"}));
            }
        }
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
        .bind(dataset_id)
        .fetch_one(pool)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error generating dataset items"}),
                &headers,
            );
        }
    }
    original::proxy(
        original,
        Request::from_parts(parts, axum::body::Body::from(bytes)),
    )
    .await
}

async fn cluster_failures(original: State<Original>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    if let Some(issue) = validation_issue(&value, "modelId", "string") {
        issues.push(issue);
    }
    if let Some(issue) = validation_issue(&value, "items", "array") {
        issues.push(issue);
    } else if let Some(items) = value.get("items").and_then(Value::as_array) {
        for (index, item) in items.iter().enumerate() {
            let prefix = format!("items.{index}");
            if !item.is_object() {
                issues.push(json!({"field":prefix,"message":format!("Invalid input: expected object, received {}", json_type_name(Some(item)))}));
                continue;
            }
            if let Some(issue) = validation_issue(item, "id", "string") {
                issues.push(json!({"field":format!("{prefix}.id"),"message":issue["message"]}));
            }
            if item.get("input").is_none() {
                issues.push(json!({"field":format!("{prefix}.input"),"message":"Invalid input: expected nonoptional, received undefined"}));
            }
            if item.get("error").is_some_and(|error| !error.is_string()) {
                issues.push(json!({"field":format!("{prefix}.error"),"message":"Invalid input: expected string"}));
            }
            if item.get("scores").is_some_and(|scores| {
                !scores
                    .as_object()
                    .is_some_and(|scores| scores.values().all(Value::is_number))
            }) {
                issues.push(json!({"field":format!("{prefix}.scores"),"message":"Invalid input: expected record of numbers"}));
            }
            if item.get("existingTags").is_some_and(|tags| {
                !tags
                    .as_array()
                    .is_some_and(|tags| tags.iter().all(Value::is_string))
            }) {
                issues.push(json!({"field":format!("{prefix}.existingTags"),"message":"Invalid input: expected array of strings"}));
            }
        }
    }
    if value.get("availableTags").is_some_and(|tags| {
        !tags
            .as_array()
            .is_some_and(|tags| tags.iter().all(Value::is_string))
    }) {
        issues.push(
            json!({"field":"availableTags","message":"Invalid input: expected array of strings"}),
        );
    }
    if value
        .get("prompt")
        .is_some_and(|prompt| !prompt.is_string())
    {
        issues.push(json!({"field":"prompt","message":"Invalid input: expected string"}));
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    original::proxy(
        original,
        Request::from_parts(parts, axum::body::Body::from(bytes)),
    )
    .await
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
