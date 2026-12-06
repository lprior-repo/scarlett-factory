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
        (Method::POST, [id, "experiments"]) => {
            create_experiment(State(original), &storage.pool, request, id).await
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
    match sqlx::query_scalar::<_, Value>("SELECT COALESCE(jsonb_agg((jsonb_strip_nulls(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'validTo',i.\"validTo\",'isDeleted',i.\"isDeleted\")) ORDER BY i.\"datasetVersion\" DESC),'[]'::jsonb) FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2").bind(item_id).bind(dataset_id).fetch_one(pool).await {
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
    match sqlx::query_scalar::<_, Value>("SELECT jsonb_strip_nulls(to_jsonb(i)-'validTo'-'isDeleted') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") FROM mastra_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"datasetVersion\"<=$3 AND (i.\"validTo\" IS NULL OR i.\"validTo\">$3) AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).bind(version).fetch_optional(pool).await {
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
    sqlx::query_scalar::<_, Value>("INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING jsonb_strip_nulls(to_jsonb(mastra_dataset_items)-'validTo'-'isDeleted') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\")")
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
    let targets_specified = value.get("targetType").is_some() || value.get("targetId").is_some();
    let scorers_specified = value
        .get("scorerIds")
        .is_some_and(|scorers| !scorers.as_array().is_some_and(Vec::is_empty));
    if value.get("start").and_then(Value::as_bool) != Some(false)
        || targets_specified
        || scorers_specified
    {
        return original::proxy(
            original,
            Request::from_parts(parts, axum::body::Body::from(bytes)),
        )
        .await;
    }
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
                json!({"error":format!("Dataset not found: {dataset_id}")}),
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
            "SELECT COALESCE(jsonb_agg(((to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt') || jsonb_build_object('attempt',COALESCE(r.attempt,0))) ORDER BY r.\"startedAt\" ASC,r.id ASC),'[]'::jsonb) FROM (SELECT * FROM mastra_experiment_results WHERE \"experimentId\"=$1 ORDER BY \"startedAt\" ASC,id ASC LIMIT $2 OFFSET $3) r",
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
