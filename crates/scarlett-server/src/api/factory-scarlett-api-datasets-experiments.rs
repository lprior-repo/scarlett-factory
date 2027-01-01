use super::*;
use sqlx::types::Json;
use std::sync::Arc;

#[path = "factory-scarlett-api-datasets-experiment-input.rs"]
pub(super) mod input;
#[path = "factory-scarlett-api-datasets-submitted-scores.rs"]
mod submitted_scores;

use super::super::{
    factory_request_auth::resolve_request_auth,
    factory_scarlett_api_stored_agents::models::Selections,
    factory_stored_judge_runtime::published_experiment_pins,
};
use input::{create_experiment_version, missing_scorer_ids, target_exists};
use targeted_scoring::ScoringRuntime;

const SETTLED_RESULT_ECHO_ROW_LIMIT: i64 = 512;
const EXPERIMENT_JSON_PROJECTION: &str = "jsonb_build_object('id',e.id,'datasetId',e.\"datasetId\",'datasetVersion',e.\"datasetVersion\",'agentVersion',e.\"agentVersion\",'targetType',e.\"targetType\",'targetId',e.\"targetId\",'scorerIds',e.\"scorerIds\",'scorerVersions',e.\"scorerVersions\",'provenance',e.provenance,'runnerAttestation',e.\"runnerAttestation\",'experimentSetId',e.\"experimentSetId\",'comparisonId',e.\"comparisonId\",'variantId',e.\"variantId\",'trialIndex',e.\"trialIndex\",'status',e.status,'totalItems',e.\"totalItems\",'succeededCount',e.\"succeededCount\",'failedCount',e.\"failedCount\",'skippedCount',e.\"skippedCount\",'startedAt',e.\"startedAt\",'completedAt',e.\"completedAt\",'createdAt',e.\"createdAt\",'updatedAt',e.\"updatedAt\") || CASE WHEN e.name IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('name',e.name) END || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END";

async fn explicit_id_result_echo(
    pool: &PgPool,
    experiment_id: &str,
    target_type: Option<&str>,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let echo = sqlx::query_as::<_, (i64, Option<Value>)>(
        r#"WITH bounded AS MATERIALIZED (
            SELECT (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt')
                || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',$2::text) AS body,
                r."startedAt" AS started_at, r.id AS id
            FROM scarlett_experiment_results r WHERE r."experimentId"=$1
            ORDER BY r."startedAt",r.id LIMIT $3
        ), summary AS (
            SELECT count(*) AS rows, coalesce(sum(octet_length(body::text)::bigint),0) AS bytes
            FROM bounded
        )
        SELECT rows, CASE WHEN rows < $3 AND bytes + 2 * rows + 2 <= $4
            THEN (SELECT COALESCE(jsonb_agg(body ORDER BY started_at,id),'[]'::jsonb) FROM bounded)
        END FROM summary"#,
    )
    .bind(experiment_id)
    .bind(target_type)
    .bind(SETTLED_RESULT_ECHO_ROW_LIMIT + 1)
    .bind(BODY_LIMIT as i64)
    .fetch_one(pool)
    .await;
    let (rows, results) = echo.map_err(|_| {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating experiment"}),
            headers,
        )
    })?;
    if rows > SETTLED_RESULT_ECHO_ROW_LIMIT {
        return Err(native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":format!("Experiment {experiment_id} has {rows} results; the explicit-id echo is bounded to {SETTLED_RESULT_ECHO_ROW_LIMIT} rows")}),
            headers,
        ));
    }
    results.ok_or_else(|| {
        native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":format!("Experiment {experiment_id} result echo exceeds the {BODY_LIMIT}-byte bound")}),
            headers,
        )
    })
}

pub(super) async fn create_experiment(
    _original: State<Original>,
    storage: &ProjectReads,
    request: Request,
    dataset_id: &str,
) -> Response {
    let pool = &storage.pool;
    let headers = request.headers().clone();
    let selections = request.extensions().get::<Arc<Selections>>().cloned();
    let scoring_auth = request
        .extensions()
        .get::<ScoringRuntime>()
        .filter(|runtime| runtime.enabled())
        .and_then(|_| resolve_request_auth(&request).ok());
    let bytes = match axum::body::to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    if bytes.is_empty() {
        return empty_body_error(&headers);
    }
    let value = match input::decode_json(&bytes) {
        Some(value) => value,
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let requested_version = match create_experiment_version(&value) {
        Ok(version) => version,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                &headers,
            );
        }
    };
    let start_requested = value.get("start").and_then(Value::as_bool) != Some(false);
    if value
        .get("scorerVersions")
        .is_some_and(|value| !value.is_null())
    {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"Scorer version pinning is not supported for native managed runs"}),
            &headers,
        );
    }
    let target_type = value.get("targetType").and_then(Value::as_str);
    let target_id = value.get("targetId").and_then(Value::as_str);
    let dataset = sqlx::query_scalar::<_, i32>("SELECT version FROM scarlett_datasets WHERE id=$1")
        .bind(dataset_id)
        .fetch_optional(pool)
        .await;
    let current_version = match dataset {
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
    if start_requested
        && (target_type.is_none_or(str::is_empty) || target_id.is_none_or(str::is_empty))
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"targetType and targetId are required to start an experiment"}),
            &headers,
        );
    }
    let version = requested_version.unwrap_or(current_version);
    if start_requested {
        let item_count = match sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"=$1 AND \"datasetVersion\"<=$2 AND (\"validTo\" IS NULL OR \"validTo\">$2) AND NOT \"isDeleted\"",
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
            json!({"error":"scorers require a target: without a target Scarlett never executes or scores items; submit flat scores via submitExperimentResult instead"}),
            &headers,
        );
    }
    if let (Some(target_type), Some(target_id)) = (target_type, target_id)
        && !target_exists(target_type, target_id)
        && !(target_type == "workflow" && target_id == super::analysis::output_processor::TARGET_ID)
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Target not found: {target_type} \"{target_id}\"")}),
            &headers,
        );
    }
    let id = value.get("id").and_then(Value::as_str);
    if let Some(id) = id {
        let mut transaction = match pool.begin().await {
            Ok(transaction) => transaction,
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error creating experiment"}),
                    &headers,
                );
            }
        };
        match super::lock_dataset(&mut transaction, dataset_id).await {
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
                    json!({"error":"Error creating experiment"}),
                    &headers,
                );
            }
        }
        let existing = sqlx::query_as::<_,
            (
                Option<String>,
                Option<String>,
                Option<String>,
                String,
                i32,
                Option<i32>,
                i32,
                i32,
                Option<String>,
                Option<String>,
            ),
        >(
            "SELECT \"datasetId\",\"targetType\",\"targetId\",status,\"totalItems\",\"datasetVersion\",\"succeededCount\",\"failedCount\",CASE WHEN \"startedAt\" IS NULL THEN NULL ELSE to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') END,CASE WHEN \"completedAt\" IS NULL THEN NULL ELSE to_char(\"completedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') END FROM scarlett_experiments WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await;
        if transaction.commit().await.is_err() {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                &headers,
            );
        }
        match existing {
            Ok(Some((
                Some(existing_dataset_id),
                existing_target_type,
                existing_target_id,
                existing_status,
                total_items,
                dataset_version,
                succeeded_count,
                failed_count,
                started_at,
                completed_at,
            ))) if existing_dataset_id == dataset_id
                && existing_target_type.as_deref() == target_type
                && existing_target_id.as_deref() == target_id =>
            {
                let managed = match sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "experimentId"=$1)"#)
                    .bind(id).fetch_one(pool).await {
                    Ok(managed) => managed,
                    Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error creating experiment"}), &headers),
                };
                let (status, started_at) = if existing_status == "pending" && !managed {
                    let update = async {
                        let mut transaction = pool.begin().await?;
                        if !super::lock_dataset(&mut transaction, dataset_id).await? {
                            transaction.rollback().await?;
                            return Ok::<_, sqlx::Error>(None);
                        }
                        let started_at = sqlx::query_scalar::<_, String>(
                            "UPDATE scarlett_experiments SET status='running',\"startedAt\"=statement_timestamp() AT TIME ZONE 'UTC',\"startedAtZ\"=statement_timestamp() AT TIME ZONE 'UTC',\"updatedAt\"=statement_timestamp() AT TIME ZONE 'UTC',\"updatedAtZ\"=statement_timestamp() AT TIME ZONE 'UTC' WHERE id=$1 AND \"datasetId\"=$2 AND status='pending' RETURNING to_char(\"startedAt\",'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
                        ).bind(id).bind(dataset_id).fetch_optional(&mut *transaction).await?;
                        transaction.commit().await?;
                        Ok(started_at)
                    }.await;
                    match update {
                        Ok(Some(started_at)) => ("running", Some(started_at)),
                        Ok(None) => (existing_status.as_str(), started_at),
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
                let (succeeded_count, failed_count, completed_at, results) = if managed {
                    let counts = sqlx::query_as::<_, (i32, i32, Option<String>)>(
                        r#"SELECT count(job.id) FILTER (WHERE job.status='succeeded')::integer,
                                  count(job.id) FILTER (WHERE job.status='failed')::integer,
                                  CASE WHEN e."completedAtZ" IS NULL THEN NULL ELSE to_char(e."completedAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') END
                           FROM scarlett_experiments e LEFT JOIN scarlett_dataset_run_jobs job ON job."experimentId"=e.id
                           WHERE e.id=$1 GROUP BY e."completedAtZ""#,
                    ).bind(id).fetch_one(pool).await;
                    let (succeeded, failed, completed) = match counts {
                        Ok(counts) => counts,
                        Err(_) => {
                            return native_json(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                json!({"error":"Error creating experiment"}),
                                &headers,
                            );
                        }
                    };
                    let status = if completed.is_some() {
                        "completed"
                    } else {
                        "running"
                    };
                    let results = if status == "completed" || status == "failed" {
                        match explicit_id_result_echo(
                            pool,
                            id,
                            existing_target_type.as_deref(),
                            &headers,
                        )
                        .await
                        {
                            Ok(results) => results,
                            Err(response) => return response,
                        }
                    } else {
                        json!([])
                    };
                    (succeeded, failed, completed, results)
                } else if existing_status == "completed" || existing_status == "failed" {
                    let results = match explicit_id_result_echo(
                        pool,
                        id,
                        existing_target_type.as_deref(),
                        &headers,
                    )
                    .await
                    {
                        Ok(results) => results,
                        Err(response) => return response,
                    };
                    (succeeded_count, failed_count, completed_at, results)
                } else {
                    (0, 0, None, json!([]))
                };
                return native_json(
                    StatusCode::OK,
                    json!({
                        "experimentId":id,
                        "status":status,
                        "totalItems":total_items,
                        "datasetVersion":dataset_version.map_or(current_version, |version| version),
                        "succeededCount":succeeded_count,
                        "failedCount":failed_count,
                        "startedAt":started_at,
                        "completedAt":completed_at,
                        "results":results
                    }),
                    &headers,
                );
            }
            Ok(Some(_)) => {
                return native_json(
                    StatusCode::CONFLICT,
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
    if start_requested
        && matches!(
            (target_type, target_id),
            (Some("agent"), Some(_))
                | (
                    Some("workflow"),
                    Some(super::analysis::output_processor::TARGET_ID)
                )
        )
    {
        let agent = match (target_type, target_id) {
            (Some("agent"), Some(id)) => {
                match super::managed::AgentRun::admit(
                    pool,
                    selections.as_deref(),
                    id,
                    &value,
                    &headers,
                )
                .await
                {
                    Ok(agent) => Some(agent),
                    Err(response) => return response,
                }
            }
            _ => None,
        };
        return super::managed::create_experiment(
            pool,
            &value,
            dataset_id,
            &headers,
            requested_version,
            agent,
        )
        .await;
    }
    let mut missing = missing_scorer_ids(&value);
    let pins = match scoring_auth {
        Some(auth)
            if !missing.is_empty()
                && (target_type, target_id)
                    == (
                        Some("workflow"),
                        Some(super::analysis::output_processor::TARGET_ID),
                    ) =>
        {
            match published_experiment_pins(pool, &auth.org_id, &missing).await {
                Ok(pins) => pins,
                Err(error) => {
                    tracing::error!(%error, "Could not resolve stored scorer versions");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error creating experiment"}),
                        &headers,
                    );
                }
            }
        }
        _ => serde_json::Map::new(),
    };
    missing.retain(|id| !pins.contains_key(*id));
    if !missing.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Experiment scorers not found: {}", missing.join(", "))}),
            &headers,
        );
    }
    if start_requested {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"native_route_unavailable"}),
            &headers,
        );
    }
    let item_count = match sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM scarlett_dataset_items WHERE \"datasetId\"=$1 AND \"datasetVersion\"<=$2 AND (\"validTo\" IS NULL OR \"validTo\">$2) AND NOT \"isDeleted\"",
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
    let Ok(experiment_item_count) = i32::try_from(item_count) else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Experiment item count exceeds the supported range"}),
            &headers,
        );
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                &headers,
            );
        }
    };
    let pin = match sqlx::query_as::<_, (i32, Option<String>, Option<String>)>(
        "SELECT version,\"organizationId\",\"projectId\" FROM scarlett_datasets WHERE id=$1 FOR UPDATE",
    )
    .bind(dataset_id)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(Some(pin)) => pin,
        Ok(None) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            transaction.rollback().await.ok();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                &headers,
            );
        }
    };
    let (locked_version, locked_organization_id, locked_project_id) = pin;
    let version = requested_version.map_or(locked_version, |version| version);
    let result = sqlx::query_as::<_, (String, String)>(
        "INSERT INTO scarlett_experiments(id,name,description,metadata,provenance,\"experimentSetId\",\"comparisonId\",\"variantId\",\"trialIndex\",\"datasetId\",\"datasetVersion\",\"targetType\",\"targetId\",\"scorerIds\",status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"startedAt\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\",\"scorerVersions\") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4::jsonb,$5::jsonb,$6,$7,$8,$9::integer,$10,$11::integer,$12,$13,$14::jsonb,'running',$15::integer,0,0,0,now(),$16,$17,now(),now(),$18) RETURNING id,to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
    )
    .bind(id)
    .bind(value.get("name").and_then(Value::as_str))
    .bind(value.get("description").and_then(Value::as_str))
    .bind(value.get("metadata").filter(|value| !value.is_null()).map(Json))
    .bind(value.get("provenance").filter(|value| !value.is_null()).map(Json))
    .bind(value.pointer("/grouping/experimentSetId").and_then(Value::as_str))
    .bind(value.pointer("/grouping/comparisonId").and_then(Value::as_str))
    .bind(value.pointer("/grouping/variantId").and_then(Value::as_str))
    .bind(value.pointer("/grouping/trialIndex").and_then(Value::as_i64).and_then(|index| i32::try_from(index).ok()))
    .bind(dataset_id)
    .bind(version)
    .bind(value.get("targetType").and_then(Value::as_str))
    .bind(value.get("targetId").and_then(Value::as_str))
    .bind(value.get("scorerIds").filter(|scorers| scorers.as_array().is_some_and(|items| !items.is_empty())).map(Json))
    .bind(experiment_item_count)
    .bind(locked_organization_id)
    .bind(locked_project_id)
    .bind((!pins.is_empty()).then_some(Json(pins)))
    .fetch_one(&mut *transaction)
    .await;
    match result {
        Ok((experiment_id, started_at)) => {
            if transaction.commit().await.is_err() {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error creating experiment"}),
                    &headers,
                );
            }
            native_json(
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
            )
        }
        Err(_) => {
            transaction.rollback().await.ok();
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error creating experiment"}),
                &headers,
            )
        }
    }
}
pub(super) async fn list_experiment_results(
    pool: &PgPool,
    headers: &HeaderMap,
    query: &str,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let page = query_value(query, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(0, |value| value);
    let per_page = query_value(query, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(10, |value| value);
    let per_page = per_page.max(0);
    let offset = page.saturating_mul(per_page);
    let pairs = form_urlencoded::parse(query.as_bytes());
    let status = pairs
        .clone()
        .find(|(name, _)| name == "status")
        .map(|(_, value)| value.into_owned());
    if let Some(status) = status.as_deref()
        && !matches!(status, "needs-review" | "reviewed" | "complete")
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"status","message":"Invalid option: expected one of \"needs-review\"|\"reviewed\"|\"complete\""}]}),
            headers,
        );
    }
    let tags = pairs
        .filter(|(name, _)| name == "tags")
        .map(|(_, value)| value.into_owned())
        .collect::<Vec<_>>();
    let tags = (!tags.is_empty()).then_some(tags);
    let order_by = form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "orderBy")
        .and_then(|(_, value)| serde_json::from_str::<Value>(&value).ok());
    let (sort_column, sort_direction) = match order_by {
        None => ("startedAt", "ASC"),
        Some(Value::Object(fields)) => {
            let column = match fields.get("field").and_then(Value::as_str) {
                Some("startedAt") => "startedAt",
                Some("createdAt") => "createdAt",
                _ => {
                    return native_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error":"Invalid query parameters","issues":[{"field":"orderBy.field","message":"Invalid input: expected one of \"startedAt\"|\"createdAt\""}]}),
                        headers,
                    );
                }
            };
            let direction = match fields.get("direction").and_then(Value::as_str) {
                Some("ASC") => "ASC",
                Some("DESC") => "DESC",
                _ => {
                    return native_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error":"Invalid query parameters","issues":[{"field":"orderBy.direction","message":"Invalid option: expected one of \"ASC\"|\"DESC\""}]}),
                        headers,
                    );
                }
            };
            (column, direction)
        }
        Some(value) => {
            let received = match value {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                _ => "array",
            };
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"orderBy","message":format!("Invalid input: expected object, received {received}")}]}),
                headers,
            );
        }
    };
    let projection =
        super::analysis::targeted_results::experiment_result_projection(r#"e."targetType""#);
    let query = format!(
        r#"SELECT
           (SELECT COALESCE(jsonb_agg(({projection}) ORDER BY r."{sort_column}" {sort_direction},r.id {sort_direction}),'[]'::jsonb)
            FROM (SELECT * FROM scarlett_experiment_results
                  WHERE "experimentId"=e.id AND ($3::text IS NULL OR status=$3)
                    AND ($4::text[] IS NULL OR tags @> to_jsonb($4::text[]))
                  ORDER BY "{sort_column}" {sort_direction},id {sort_direction} LIMIT $5 OFFSET $6) r),
           (SELECT count(*) FROM scarlett_experiment_results
            WHERE "experimentId"=e.id AND ($3::text IS NULL OR status=$3)
              AND ($4::text[] IS NULL OR tags @> to_jsonb($4::text[])))
           FROM scarlett_experiments e WHERE e.id=$1 AND e."datasetId"=$2"#,
    );
    let result = sqlx::query_as::<_, (Value, i64)>(&query)
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(status)
        .bind(tags)
        .bind(per_page)
        .bind(offset)
        .fetch_optional(pool)
        .await;
    match result {
        Ok(Some((results, total))) => native_json(
            StatusCode::OK,
            json!({"results":results,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),
            headers,
        ),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing experiment results"}),
            headers,
        ),
    }
}
pub(super) async fn get_dataset_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let sql = format!(
        "SELECT {EXPERIMENT_JSON_PROJECTION} FROM scarlett_experiments e WHERE id=$1 AND \"datasetId\"=$2"
    );
    match sqlx::query_scalar::<_, Value>(&sql)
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
pub(super) async fn experiments(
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
    if method == Method::DELETE
        && let [id] = segments.as_slice()
    {
        return delete_experiment(pool, headers, None, id, query).await;
    }
    if method == Method::GET && segments == ["review-summary"] {
        return match sqlx::query_scalar::<_, Value>("SELECT COALESCE(jsonb_agg(jsonb_build_object('experimentId',\"experimentId\",'total',total,'needsReview',\"needsReview\",'reviewed',reviewed,'complete',complete)),'[]'::jsonb) FROM (SELECT \"experimentId\",COUNT(*)::int total,SUM(CASE WHEN status='needs-review' THEN 1 ELSE 0 END)::int \"needsReview\",SUM(CASE WHEN status='reviewed' THEN 1 ELSE 0 END)::int reviewed,SUM(CASE WHEN status='complete' THEN 1 ELSE 0 END)::int complete FROM scarlett_experiment_results GROUP BY \"experimentId\") r").fetch_one(pool).await {
            Ok(counts) => native_json(StatusCode::OK, json!({"counts":counts}), headers),
            Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting review summary"}), headers),
        };
    }
    if method == Method::GET && segments.len() == 1 {
        let id = segments[0];
        let organization = query_value(query, "organizationId");
        let project = query_value(query, "projectId");
        if organization.is_some() || project.is_some() {
            let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM scarlett_experiments WHERE id=$1 AND ($2::text IS NULL OR \"organizationId\"=$2) AND ($3::text IS NULL OR \"projectId\"=$3))").bind(id).bind(&organization).bind(&project).fetch_one(pool).await.unwrap_or(false);
            if !exists { return native_json(StatusCode::NOT_FOUND, json!({"error":format!("Experiment not found: {id}")}), headers); }
        }
        let sql =
            format!("SELECT {EXPERIMENT_JSON_PROJECTION} FROM scarlett_experiments e WHERE id=$1");
        return match sqlx::query_scalar::<_, Value>(&sql)
            .bind(id)
            .fetch_optional(pool)
            .await
        {
            Ok(Some(experiment)) => native_json(StatusCode::OK, experiment, headers),
            Ok(None) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {id}")}),
                headers,
            ),
            Err(_) => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error getting experiment"}),
                headers,
            ),
        };
    }
    native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers)
}

pub(super) async fn list_experiments(
    pool: &PgPool,
    headers: &HeaderMap,
    query: &str,
    dataset_id: Option<&str>,
    default_per_page: i64,
) -> Response {
    if let Some(dataset_id) = dataset_id
        && !matches!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM scarlett_datasets WHERE id=$1)"
            )
            .bind(dataset_id)
            .fetch_one(pool)
            .await,
            Ok(true)
        )
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Dataset not found"}),
            headers,
        );
    }
    let parse_nonnegative = |key: &str, default: Option<i64>| -> Result<Option<i64>, Response> {
        let Some(value) = query_value(query, key) else {
            return Ok(default);
        };
        match value.parse::<i64>() {
            Ok(number) if (0..=9_007_199_254_740_991).contains(&number) => Ok(Some(number)),
            _ => Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":key,"message":"Invalid input: expected nonnegative safe integer"}]}),
                headers,
            )),
        }
    };
    let page = match parse_nonnegative("page", Some(0)) {
        Ok(Some(page)) => page,
        Ok(None) => unreachable!(),
        Err(response) => return response,
    };
    let per_page = match parse_nonnegative("perPage", Some(default_per_page)) {
        Ok(Some(per_page)) => per_page,
        Ok(None) => unreachable!(),
        Err(response) => return response,
    };
    let trial_index = match parse_nonnegative("trialIndex", None) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let target_type = query_value(query, "targetType");
    if target_type
        .as_deref()
        .is_some_and(|value| !["agent", "agent-controller", "workflow", "scorer", "processor"].contains(&value))
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"targetType","message":"Invalid option"}]}),
            headers,
        );
    }
    let raw_order_json = query_value(query, "orderBy").and_then(|v| serde_json::from_str::<Value>(&v).ok()).and_then(|v| v.get("field").and_then(Value::as_str).map(|f| (f.to_owned(), v.get("direction").and_then(Value::as_str).unwrap_or("ASC").to_owned())));
    let raw_order_field = raw_order_json.as_ref().map(|(f, _)| f.clone()).or_else(|| query_value(query, "orderBy[field]"));
    let raw_order_direction = raw_order_json.as_ref().map(|(_, d)| d.clone()).or_else(|| query_value(query, "orderBy[direction]"));
    if raw_order_field.is_some() != raw_order_direction.is_some() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"orderBy","message":"Invalid input"}]}),
            headers,
        );
    }
    let order_field = raw_order_field.unwrap_or_else(|| "createdAt".to_owned());
    let order_direction = raw_order_direction.unwrap_or_else(|| "DESC".to_owned());
    let sort_column = match order_field.as_str() {
        "createdAt" => "e.\"createdAt\"",
        "status" => "e.status",
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"orderBy.field","message":"Invalid option"}]}),
                headers,
            );
        }
    };
    if !["ASC", "DESC"].contains(&order_direction.as_str()) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"orderBy.direction","message":"Invalid option"}]}),
            headers,
        );
    }
    let offset = page.saturating_mul(per_page);
    let empty_page = per_page == 0;
    let experiment_set_id = query_value(query, "experimentSetId");
    let comparison_id = query_value(query, "comparisonId");
    let variant_id = query_value(query, "variantId");
    let target_id = query_value(query, "targetId");
    let projection = EXPERIMENT_JSON_PROJECTION;
    let order = format!("{sort_column} {order_direction},e.id ASC");
    let sql = format!(
        "WITH filtered AS (SELECT * FROM scarlett_experiments e WHERE ($1::text IS NULL OR e.\"datasetId\"=$1) AND ($2::text IS NULL OR e.\"experimentSetId\"=$2) AND ($3::text IS NULL OR e.\"comparisonId\"=$3) AND ($4::text IS NULL OR e.\"variantId\"=$4) AND ($5::bigint IS NULL OR e.\"trialIndex\"=$5) AND ($6::text IS NULL OR e.\"targetType\"=$6) AND ($7::text IS NULL OR e.\"targetId\"=$7)) SELECT COALESCE((SELECT jsonb_agg(({projection}) ORDER BY {order}) FROM (SELECT * FROM filtered e ORDER BY {order} LIMIT $8 OFFSET $9) e),'[]'::jsonb),(SELECT count(*) FROM filtered)"
    );
    let result = sqlx::query_as::<_, (Value, i64)>(&sql)
        .bind(dataset_id)
        .bind(experiment_set_id)
        .bind(comparison_id)
        .bind(variant_id)
        .bind(trial_index)
        .bind(target_type)
        .bind(target_id)
        .bind(per_page)
        .bind(offset)
        .fetch_one(pool)
        .await;
    match result {
        Ok((experiments, total)) => native_json(
            StatusCode::OK,
            json!({"experiments":experiments,"pagination":{"total":total,"page":page,"perPage":json!(per_page),"hasMore":if empty_page { total>0 } else { offset.saturating_add(per_page)<total}}}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing experiments"}),
            headers,
        ),
    }
}

pub(super) async fn update_experiment(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if value.as_object().is_some_and(|obj| obj.keys().any(|k| !matches!(k.as_str(), "name" | "description" | "metadata"))) {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid request body","issues":[{"field":"name","message":"Unrecognized key"}]}), &headers);
    }
    let updated = async {
        let mut transaction = pool.begin().await?;
        if !super::lock_dataset(&mut transaction, dataset_id).await? {
            transaction.rollback().await?;
            return Ok::<_, sqlx::Error>(None);
        }
        let exists = sqlx::query_scalar::<_, i32>("SELECT 1 FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2 FOR UPDATE")
            .bind(experiment_id).bind(dataset_id).fetch_optional(&mut *transaction).await?;
        if exists.is_none() {
            transaction.rollback().await?;
            return Ok(None);
        }
        let managed = sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "datasetId"=$1 AND "experimentId"=$2)"#)
            .bind(dataset_id).bind(experiment_id).fetch_one(&mut *transaction).await?;
        if managed {
            transaction.rollback().await?;
            return Ok(Some(false));
        }
        let result = sqlx::query("UPDATE scarlett_experiments SET name=COALESCE($3,name),description=COALESCE($4,description),metadata=COALESCE($5::jsonb,metadata),\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1 AND \"datasetId\"=$2")
            .bind(experiment_id)
            .bind(dataset_id)
            .bind(value.get("name").and_then(Value::as_str))
            .bind(value.get("description").and_then(Value::as_str))
            .bind(json_field(&value, "metadata"))
            .execute(&mut *transaction).await?;
        transaction.commit().await?;
        Ok(Some(result.rows_affected() > 0))
    }.await;
    match updated {
        Ok(Some(true)) => get_dataset_experiment(pool, &headers, dataset_id, experiment_id).await,
        Ok(Some(false)) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"Managed experiments are controlled by the durable worker"}),
            &headers,
        ),
        Ok(None) => native_json(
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

pub(super) async fn delete_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: Option<&str>,
    experiment_id: &str,
    query: &str,
) -> Response {
    let organization = query_value(query, "organizationId");
    let project = query_value(query, "projectId");
    let mut managed_conflict = false;
    let deleted = async {
        let mut transaction = pool.begin().await?;
        let dataset_id = match dataset_id {
            Some(dataset_id) => Some(dataset_id.to_owned()),
            None => sqlx::query_scalar::<_, Option<String>>(
                "SELECT \"datasetId\" FROM scarlett_experiments WHERE id=$1",
            )
            .bind(experiment_id)
            .fetch_optional(&mut *transaction)
            .await?
            .flatten(),
        };
        if let Some(dataset_id) = dataset_id.as_deref()
            && !super::lock_dataset(&mut transaction, dataset_id).await?
        {
            return Ok::<_, sqlx::Error>(false);
        }
        let row = match dataset_id.as_deref() {
            Some(dataset_id) => {
                sqlx::query(
                    r#"SELECT id FROM scarlett_experiments WHERE id=$1 AND "datasetId"=$2
                   AND ($3::text IS NULL OR "organizationId"=$3)
                   AND ($4::text IS NULL OR "projectId"=$4) FOR UPDATE"#,
                )
                .bind(experiment_id)
                .bind(dataset_id)
                .bind(&organization)
                .bind(&project)
                .fetch_optional(&mut *transaction)
                .await?
            }
            None => {
                sqlx::query(
                    r#"SELECT id FROM scarlett_experiments WHERE id=$1 AND "datasetId" IS NULL
                   AND ($2::text IS NULL OR "organizationId"=$2)
                   AND ($3::text IS NULL OR "projectId"=$3) FOR UPDATE"#,
                )
                .bind(experiment_id)
                .bind(&organization)
                .bind(&project)
                .fetch_optional(&mut *transaction)
                .await?
            }
        };
        if row.is_none() {
            if organization.is_some() || project.is_some() { return Ok::<_, sqlx::Error>(true); }
            return Ok::<_, sqlx::Error>(false);
        }
        let has_jobs = sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "experimentId"=$1)"#,
        )
        .bind(experiment_id)
        .fetch_one(&mut *transaction)
        .await?;
        if has_jobs {
            managed_conflict = true;
            transaction.rollback().await?;
            return Ok::<_, sqlx::Error>(false);
        }
        targeted_scoring::discard(&mut transaction, None, Some(experiment_id), None).await?;
        sqlx::query(r#"DELETE FROM scarlett_experiment_results WHERE "experimentId"=$1"#)
            .bind(experiment_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM scarlett_experiments WHERE id=$1")
            .bind(experiment_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }
    .await;
    match deleted {
        Ok(false) if managed_conflict => native_json(
            StatusCode::CONFLICT,
            json!({"error":"Managed experiments are controlled by the durable worker"}),
            headers,
        ),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment not found: {experiment_id}")}),
            headers,
        ),
        Ok(_) => native_json(StatusCode::OK, json!({"success":true}), headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting experiment"}),
            headers,
        ),
    }
}

pub(super) async fn submit_result(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
    };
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
    let outcome = async {
        let mut transaction = pool.begin().await?;
        if !lock_dataset(&mut transaction, dataset_id).await? {
            return Ok::<Response, sqlx::Error>(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            ));
        }
        let experiment = sqlx::query_as::<_, (Option<String>, Option<String>, String, Option<i32>, i32, Option<String>, Option<String>)>(
            "SELECT \"targetType\",\"targetId\",status,\"datasetVersion\",\"totalItems\",\"organizationId\",\"projectId\" FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2 FOR UPDATE",
        )
        .bind(experiment_id)
        .bind(dataset_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((target_type, target_id, status, dataset_version, _, organization_id, project_id)) = experiment else {
            return Ok::<Response, sqlx::Error>(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {experiment_id}")}),
                &headers,
            ));
        };
        let managed = sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "datasetId"=$1 AND "experimentId"=$2)"#)
            .bind(dataset_id).bind(experiment_id).fetch_one(&mut *transaction).await?;
        if managed {
            transaction.rollback().await?;
            return Ok(native_json(StatusCode::CONFLICT, json!({"error":"Managed experiment results are owned by the durable worker"}), &headers));
        }
        if let Some(target_type) = target_type {
            return Ok(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":format!("Experiment {experiment_id} has a target ({target_type} \"{}\"); results are produced by Scarlett, not ingested. Use runExperimentItem instead.", target_id.as_deref().map_or("undefined", |target_id| target_id))}),
                &headers,
            ));
        }
        if status == "completed" || status == "failed" {
            return Ok(native_json(
                StatusCode::CONFLICT,
                json!({"error":format!("Experiment {experiment_id} is already {status}; no further results can be submitted")}),
                &headers,
            ));
        }
        let item = sqlx::query_as::<_, (Value, Option<Value>, Option<Value>)>(
            "SELECT input,\"groundTruth\",metadata FROM scarlett_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND \"datasetVersion\"<=COALESCE($3,\"datasetVersion\") AND (\"validTo\" IS NULL OR \"validTo\">COALESCE($3,\"datasetVersion\")) AND NOT \"isDeleted\" ORDER BY \"datasetVersion\" DESC LIMIT 1",
        )
        .bind(item_id)
        .bind(dataset_id)
        .bind(dataset_version)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((item_input, item_ground_truth, item_metadata)) = item else {
            return Ok(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Item {item_id} not found in dataset {dataset_id} at version {}", dataset_version.map_or("undefined".to_owned(), |version| version.to_string()))}),
                &headers,
            ));
        };
        let purge_metadata = sqlx::query_scalar::<_, Value>(
            "SELECT metadata FROM scarlett_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND metadata->>'__purged'='true' ORDER BY \"datasetVersion\" DESC LIMIT 1",
        )
        .bind(item_id)
        .bind(dataset_id)
        .fetch_optional(&mut *transaction)
        .await?;
        let result = upsert_result(
            &mut transaction,
            &body,
            experiment_id,
            item_id,
            ExperimentResultDefaults {
                item_version: dataset_version.map_or(0, |version| version),
                organization_id: organization_id.clone(),
                project_id: project_id.clone(),
                item_input,
                item_ground_truth,
                item_metadata,
                purge_metadata,
            },
        )
        .await?;
        transaction.commit().await?;
        let scores = body.get("scores").and_then(Value::as_array);
        let score_failures = match scores {
            Some(scores) => {
                submitted_scores::SubmittedScores {
                    user_id: &auth.user_id,
                    org_id: organization_id.as_deref().unwrap_or(&auth.org_id),
                    project_id: project_id.as_deref(),
                    dataset_id,
                    experiment_id,
                    item_id,
                    attempt: body.get("attempt").and_then(Value::as_i64).unwrap_or(0),
                    trace_id: body.get("traceId").and_then(Value::as_str),
                    input: &result["input"],
                    output: &result["output"],
                }
                .save(pool, scores)
                .await
            }
            None => Vec::new(),
        };
        let mut response = result;
        response["scoreFailures"] = Value::Array(score_failures);
        Ok(native_json(StatusCode::OK, response, &headers))
    }
    .await;
    match outcome {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(%error, "Could not submit dataset experiment result");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error submitting experiment result"}),
                &headers,
            )
        }
    }
}

pub(super) struct ExperimentResultDefaults {
    item_version: i32,
    organization_id: Option<String>,
    project_id: Option<String>,
    item_input: Value,
    item_ground_truth: Option<Value>,
    item_metadata: Option<Value>,
    purge_metadata: Option<Value>,
}

async fn upsert_result(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    body: &Value,
    experiment_id: &str,
    item_id: &str,
    defaults: ExperimentResultDefaults,
) -> sqlx::Result<Value> {
    let ExperimentResultDefaults {
        item_version,
        organization_id,
        project_id,
        item_input,
        item_ground_truth,
        item_metadata,
        purge_metadata,
    } = defaults;
    let purged = purge_metadata.is_some();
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
    sqlx::query_scalar::<_, Value>(
        r#"WITH existing AS (
            SELECT id FROM scarlett_experiment_results
            WHERE "experimentId"=$1 AND "itemId"=$2 AND COALESCE(attempt,0)=$3::bigint::integer
            LIMIT 1
        ), updated AS (
            UPDATE scarlett_experiment_results
            SET "itemDatasetVersion"=$4, input=$5, output=$6, "groundTruth"=$7, metadata=$8, error=$9,
                "startedAt"=COALESCE($13::text::timestamptz,now()) AT TIME ZONE 'UTC',
                "startedAtZ"=COALESCE($13::text::timestamptz,now()),
                "completedAt"=COALESCE($14::text::timestamptz,now()) AT TIME ZONE 'UTC',
                "completedAtZ"=COALESCE($14::text::timestamptz,now()),
                "retryCount"=0, attempt=$3::bigint::integer, "traceId"=$10,
                status=NULL, tags=NULL, "toolMockReport"=NULL,
                comment=CASE WHEN $15 THEN NULL ELSE comment END
            WHERE id=(SELECT id FROM existing) RETURNING *
        ), inserted AS (
            INSERT INTO scarlett_experiment_results(
                id,"experimentId","itemId","itemDatasetVersion",input,output,"groundTruth",metadata,error,
                "startedAt","startedAtZ","completedAt","completedAtZ","retryCount",attempt,"traceId",
                "organizationId","projectId","createdAt","createdAtZ"
            )
            SELECT gen_random_uuid()::text,$1,$2,$4,$5,$6,$7,$8,$9,
                COALESCE($13::text::timestamptz,now()) AT TIME ZONE 'UTC',COALESCE($13::text::timestamptz,now()),
                COALESCE($14::text::timestamptz,now()) AT TIME ZONE 'UTC',COALESCE($14::text::timestamptz,now()),
                0,$3::bigint::integer,$10,$11,$12,now(),now()
            WHERE NOT EXISTS(SELECT 1 FROM existing) RETURNING *
        )
        SELECT (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt'-'organizationId'-'projectId')
            || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',NULL::text)
        FROM (SELECT * FROM updated UNION ALL SELECT * FROM inserted) r"#,
    )
        .bind(experiment_id)
        .bind(item_id)
        .bind(attempt)
        .bind(item_version)
        .bind(Json(if purged { Value::Null } else { input }))
        .bind(result_json(body, "output", purged))
        .bind((!purged && !ground_truth.is_null()).then_some(Json(ground_truth)))
        .bind(purge_metadata.or(item_metadata).map(Json))
        .bind(result_json(body, "error", purged))
        .bind(body.get("traceId").and_then(Value::as_str))
        .bind(organization_id)
        .bind(project_id)
        .bind(started_at)
        .bind(completed_at)
        .bind(purged)
        .fetch_one(&mut **transaction)
        .await
}

fn result_json<'a>(body: &'a Value, field: &str, purged: bool) -> Option<Json<&'a Value>> {
    body.get(field)
        .filter(|value| !purged && !value.is_null())
        .map(Json)
}

pub(super) async fn finalize_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let finalized = async {
        let mut transaction = pool.begin().await?;
        if !lock_dataset(&mut transaction, dataset_id).await? {
            transaction.rollback().await?;
            return Ok::<_, sqlx::Error>(Some(native_json(StatusCode::NOT_FOUND, json!({"error":"Dataset not found"}), headers)));
        }
        let managed = sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "datasetId"=$1 AND "experimentId"=$2)"#)
            .bind(dataset_id).bind(experiment_id).fetch_one(&mut *transaction).await?;
        if managed {
            return Ok::<_, sqlx::Error>(Some(native_json(StatusCode::CONFLICT, json!({"error":"Managed experiments are finalized by the durable worker"}), headers)));
        }
        sqlx::query("WITH item_outcomes AS (SELECT \"itemId\",bool_or(error IS NULL) AS succeeded FROM scarlett_experiment_results WHERE \"experimentId\"=$1 GROUP BY \"itemId\"), counts AS (SELECT count(*) FILTER (WHERE succeeded)::integer AS succeeded,count(*) FILTER (WHERE NOT succeeded)::integer AS failed,count(*)::integer AS recorded FROM item_outcomes) UPDATE scarlett_experiments e SET status='completed',\"succeededCount\"=counts.succeeded,\"failedCount\"=counts.failed,\"skippedCount\"=GREATEST(0,e.\"totalItems\"-counts.recorded),\"completedAt\"=now() AT TIME ZONE 'UTC',\"completedAtZ\"=now(),\"updatedAt\"=now() AT TIME ZONE 'UTC',\"updatedAtZ\"=now() FROM counts WHERE e.id=$1 AND e.\"datasetId\"=$2 AND e.status NOT IN ('completed','failed')")
            .bind(experiment_id)
            .bind(dataset_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok::<_, sqlx::Error>(None)
    }
    .await;
    let finalized = match finalized {
        Ok(Some(response)) => return response,
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Err(error) = finalized {
        tracing::error!(%error, "Could not finalize dataset experiment");
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error finalizing experiment"}),
            headers,
        );
    }
    get_dataset_experiment(pool, headers, dataset_id, experiment_id).await
}

#[path = "factory-scarlett-api-datasets-result-review.rs"]
mod result_review;

pub(super) async fn update_experiment_result(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
    };
    match sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM scarlett_experiments e JOIN scarlett_datasets d ON d.id=e.\"datasetId\"
         WHERE e.id=$1 AND e.\"datasetId\"=$2
         AND (e.\"organizationId\" IS NULL OR e.\"organizationId\"=$3)
         AND (d.\"organizationId\" IS NULL OR d.\"organizationId\"=$3)",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .bind(&auth.org_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {experiment_id}")}),
                request.headers(),
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating experiment result"}),
                request.headers(),
            );
        }
    }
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
    let result = result_review::persist_result_review(
        pool,
        dataset_id,
        experiment_id,
        result_id,
        &auth.org_id,
        &patch,
    )
    .await;
    match result {
        Ok(result_review::ReviewMutation::Updated(result)) => {
            native_json(StatusCode::OK, result, &headers)
        }
        Ok(result_review::ReviewMutation::Missing) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Experiment result not found: {result_id}")}),
            &headers,
        ),
        Ok(result_review::ReviewMutation::Managed) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"Managed experiment results are owned by the durable worker"}),
            &headers,
        ),
        Err(error) => {
            tracing::error!(%error, "Could not update dataset experiment result review");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error updating experiment result"}),
                &headers,
            )
        }
    }
}
