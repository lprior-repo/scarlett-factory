//! Native PostgreSQL-backed handlers for the dataset HTTP surface.
//! Installed handler references: `@mastra/server/dist/server/handlers/datasets.js:85-124,259-349`;
//! schema reference: `@mastra/core/dist/constants-CFWgIaqA.js:2774-2930`.
//! Installed version/history/batch routes: `@mastra/server/dist/server/handlers/datasets.js:979-1125`;
//! experiment read routes: `@mastra/server/dist/server/handlers/datasets.js:468-555,591-626`;
//! storage implementations: `@mastra/pg/dist/index.js:7388-7419,7514-7575,7846-7877,8078-8174,8540-8559`.
use super::*;
use axum::{Extension, extract::State, http::Method, response::Response};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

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
    let result = sqlx::query_as::<_, (Value, i64)>("SELECT COALESCE(jsonb_agg((jsonb_strip_nulls(to_jsonb(d)) || jsonb_build_object('organizationId',d.\"organizationId\",'projectId',d.\"projectId\",'candidateKey',d.\"candidateKey\",'candidateId',d.\"candidateId\")) ORDER BY d.\"createdAt\" DESC), '[]'::jsonb), (SELECT count(*) FROM mastra_datasets) FROM (SELECT * FROM mastra_datasets ORDER BY \"createdAt\" DESC LIMIT $1 OFFSET $2) d")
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
        "SELECT jsonb_strip_nulls(to_jsonb(d)) || jsonb_build_object('organizationId',d.\"organizationId\",'projectId',d.\"projectId\",'candidateKey',d.\"candidateKey\",'candidateId',d.\"candidateId\") FROM mastra_datasets d WHERE id=$1",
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
    match sqlx::query_as::<_,(Value,i64)>("SELECT COALESCE(jsonb_agg((jsonb_strip_nulls(to_jsonb(i)-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\")) ORDER BY i.\"createdAt\" DESC),'[]'::jsonb),(SELECT count(*) FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\") FROM (SELECT * FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"validTo\" IS NULL AND NOT \"isDeleted\" ORDER BY \"createdAt\" DESC LIMIT $2 OFFSET $3) i").bind(id).bind(per_page).bind(offset).fetch_one(pool).await {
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
        (Method::GET, [id, "experiments"]) => {
            list_experiments(&storage.pool, request.headers(), &query, Some(id), 10).await
        }
        (Method::GET, [id, "versions"]) => {
            list_versions(&storage.pool, request.headers(), id, &query).await
        }
        (Method::GET, [id, "items", item_id, "history"]) => {
            item_history(&storage.pool, request.headers(), id, item_id).await
        }
        (Method::GET, [id, "items", item_id, "versions", version]) => {
            item_version(&storage.pool, request.headers(), id, item_id, version).await
        }
        (Method::POST, [id, "items", "batch"]) => batch_add_items(&storage.pool, request, id).await,
        (Method::DELETE, [id, "items", "batch"]) => {
            batch_delete_items(&storage.pool, request, id).await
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
    let result = sqlx::query("INSERT INTO mastra_datasets(id,name,description,metadata,\"inputSchema\",\"groundTruthSchema\",\"requestContextSchema\",\"targetType\",\"targetIds\",\"scorerIds\",version,\"createdAt\",\"updatedAt\") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8,$9::jsonb,$10::jsonb,0,now(),now()) RETURNING jsonb_strip_nulls(to_jsonb(mastra_datasets)) || jsonb_build_object('organizationId',\"organizationId\",'projectId',\"projectId\",'candidateKey',\"candidateKey\",'candidateId',\"candidateId\")")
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
    match sqlx::query("UPDATE mastra_datasets SET name=COALESCE($2,name), description=COALESCE($3,description), metadata=COALESCE($4::jsonb,metadata), \"updatedAt\"=now() WHERE id=$1 RETURNING jsonb_strip_nulls(to_jsonb(mastra_datasets)) || jsonb_build_object('organizationId',\"organizationId\",'projectId',\"projectId\",'candidateKey',\"candidateKey\",'candidateId',\"candidateId\")").bind(id).bind(value.get("name").and_then(Value::as_str)).bind(value.get("description").and_then(Value::as_str)).bind(json_field(&value,"metadata")).fetch_optional(pool).await {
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
    let result = sqlx::query("INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING (jsonb_strip_nulls(to_jsonb(mastra_dataset_items)-'validTo'-'isDeleted') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\"))")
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
    match sqlx::query_scalar::<_,Value>("SELECT (jsonb_strip_nulls(to_jsonb(i)-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\")) FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\" IS NULL AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).fetch_optional(pool).await {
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
