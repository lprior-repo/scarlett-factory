use super::*;
use sqlx::types::Json;
use std::sync::Arc;

#[path = "datasets-experiment-await.rs"]
pub(super) mod completion;
#[path = "datasets-experiment-input.rs"]
pub(super) mod input;
#[path = "datasets-experiment-reads.rs"]
mod reads;
#[path = "datasets-experiment-writes.rs"]
mod writes;
#[path = "datasets-experiment-variants.rs"]
mod variants;
pub(super) use reads::*;
pub(super) use writes::*;

use super::super::{
    stored_agents::models::Selections,
    stored_judge_runtime::published_experiment_pins,
};
use input::{create_experiment_version, missing_scorer_ids, target_exists};
use targeted_scoring::ScoringRuntime;

const SETTLED_RESULT_ECHO_ROW_LIMIT: i64 = 512;
const EXPERIMENT_JSON_PROJECTION: &str = "jsonb_build_object('id',e.id,'datasetId',e.\"datasetId\",'datasetVersion',e.\"datasetVersion\",'agentVersion',e.\"agentVersion\",'targetType',e.\"targetType\",'targetId',e.\"targetId\",'scorerIds',e.\"scorerIds\",'scorerVersions',e.\"scorerVersions\",'provenance',e.provenance,'runnerAttestation',e.\"runnerAttestation\",'experimentSetId',e.\"experimentSetId\",'comparisonId',e.\"comparisonId\",'variantId',e.\"variantId\",'trialIndex',e.\"trialIndex\",'status',e.status,'totalItems',e.\"totalItems\",'succeededCount',e.\"succeededCount\",'failedCount',e.\"failedCount\",'skippedCount',e.\"skippedCount\",'startedAt',e.\"startedAt\",'completedAt',e.\"completedAt\",'createdAt',e.\"createdAt\",'updatedAt',e.\"updatedAt\") || CASE WHEN e.name IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('name',e.name) END || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END || CASE WHEN e.\"requestContext\" IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('requestContext',e.\"requestContext\") END";

async fn explicit_id_result_echo(
    pool: &PgPool,
    experiment_id: &str,
    target_type: Option<&str>,
    headers: &HeaderMap,
    scope: &StoredScope,
) -> Result<Value, Response> {
    let echo = sqlx::query_as::<_, (i64, Option<Value>)>(
        r#"WITH bounded AS MATERIALIZED (
            SELECT (to_jsonb(r)-'startedAtZ'-'completedAtZ'-'createdAtZ'-'attempt')
                || jsonb_build_object('attempt',COALESCE(r.attempt,0),'targetType',$2::text)
                || COALESCE((SELECT jsonb_build_object('scores', j.scores)
                    FROM scarlett_experiment_scorer_jobs j WHERE j."resultId"=r.id
                    AND j."experimentId"=r."experimentId" AND j."organizationId"=$5
                    AND j."projectId"=$6 AND j.scores IS NOT NULL), '{}'::jsonb) AS body,
                r."startedAt" AS started_at, r.id AS id
            FROM scarlett_experiment_results r WHERE r."experimentId"=$1
              AND r."organizationId"=$5 AND r."projectId"=$6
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
    .bind(scope.org_id())
    .bind(scope.project_key())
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

async fn resolve_requested_pins(
    pool: &PgPool,
    scope: &StoredScope,
    requested: Option<&Value>,
    headers: &HeaderMap,
) -> Result<serde_json::Map<String, Value>, Response> {
    let Some(pins) = requested.and_then(Value::as_object) else {
        return Ok(serde_json::Map::new());
    };
    if pins.is_empty() {
        return Ok(serde_json::Map::new());
    }
    let ids: Vec<_> = pins.keys().map(String::as_str).collect();
    let resolved = published_experiment_pins(pool, scope, &ids, requested).await.map_err(|error| {
        tracing::error!(%error, "Could not resolve requested scorer versions");
        native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error creating experiment"}), headers)
    })?;
    if &resolved != pins {
        return Err(native_json(StatusCode::BAD_REQUEST,
            json!({"error":"Scorer version is not published for this project and scorer"}), headers));
    }
    Ok(resolved)
}

pub(super) async fn create_experiment(
    _original: State<Original>,
    storage: &ProjectReads,
    request: Request,
    dataset_id: &str,
    scope: &StoredScope,
    wait_for_completion: bool,
) -> Response {
    let pool = &storage.pool;
    let headers = request.headers().clone();
    let project_scope = request.extensions().get::<super::contract::ProjectScope>().cloned();
    let selections = request.extensions().get::<Arc<Selections>>().cloned();
    let scoring_runtime = request.extensions().get::<ScoringRuntime>().cloned();
    let scoring_enabled = scoring_runtime.as_ref().is_some_and(ScoringRuntime::enabled);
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
    let mut value = match input::decode_json(&bytes) {
        Some(value) => value,
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let legacy_trial = if value.pointer("/grouping/trialIndex").is_some()
        && value.pointer("/metadata/trialProtocol").is_none()
    {
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            match sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2 AND \"organizationId\"=$3 AND \"projectId\"=$4 AND metadata->'trialProtocol' IS NULL)",
            ).bind(id).bind(dataset_id).bind(scope.org_id()).bind(scope.project_key()).fetch_one(pool).await {
                Ok(exists) => exists,
                Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error reading experiment"}), &headers),
            }
        } else { false }
    } else { false };
    let requested_version = match create_experiment_version(&value, legacy_trial) {
        Ok(version) => version,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                &headers,
            );
        }
    };
    if let Err(response) = variants::admit(&mut value, scope.project_key(), &headers).await {
        return response;
    }
    let start_requested = value.get("start").and_then(Value::as_bool) != Some(false);
    let target_type = value.get("targetType").and_then(Value::as_str);
    let target_id = value.get("targetId").and_then(Value::as_str);
    let managed_start = start_requested && matches!(target_type, Some("agent" | "agent-controller" | "workflow" | "scorer"));
    let _waiter = if wait_for_completion {
        if !managed_start {
            return native_json(StatusCode::BAD_REQUEST,
                json!({"error":"Starting and waiting requires an executable target and cannot be create-only"}), &headers);
        }
        if !value.get("id").and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty() && id.len() <= 256)
        {
            return native_json(StatusCode::BAD_REQUEST,
                json!({"error":"Starting and waiting requires an experiment id of 1 to 256 bytes for retries"}), &headers);
        }
        match completion::WAITERS.try_acquire() {
            Ok(permit) => Some(permit),
            Err(_) => return native_json(StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"Too many callers are waiting for experiments"}), &headers),
        }
    } else {
        None
    };
    let dataset = sqlx::query_scalar::<_, i32>(r#"SELECT version FROM scarlett_datasets
        WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3"#)
        .bind(dataset_id)
        .bind(scope.org_id())
        .bind(scope.project_key())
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
    if start_requested && !wait_for_completion {
        let item_count = match sqlx::query_scalar::<_, i64>(
            r#"SELECT count(*) FROM scarlett_dataset_items i JOIN scarlett_datasets d ON d.id=i."datasetId"
                WHERE d.id=$1 AND d."organizationId"=$3 AND d."projectId"=$4
                  AND i."datasetVersion"<=$2 AND (i."validTo" IS NULL OR i."validTo">$2) AND NOT i."isDeleted""#,
        )
        .bind(dataset_id)
        .bind(version)
        .bind(scope.org_id())
        .bind(scope.project_key())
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
    let mut requested_version = requested_version;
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
        match super::lock_dataset_scoped(&mut transaction, dataset_id, scope).await {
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
            "SELECT \"datasetId\",\"targetType\",\"targetId\",status,\"totalItems\",\"datasetVersion\",\"succeededCount\",\"failedCount\",CASE WHEN \"startedAt\" IS NULL THEN NULL ELSE to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') END,CASE WHEN \"completedAt\" IS NULL THEN NULL ELSE to_char(\"completedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') END FROM scarlett_experiments WHERE id=$1 AND \"organizationId\"=$2 AND \"projectId\"=$3",
        )
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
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
            Ok(Some((Some(ds), kind, target, status, _, pin, ..)))
                if managed_start
                    && ds == dataset_id && kind.as_deref() == target_type
                    && target.as_deref() == target_id && status == "pending" =>
            {
                requested_version = pin.or(requested_version);
            }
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
                let managed = match sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(
                    SELECT 1 FROM scarlett_dataset_run_jobs j JOIN scarlett_experiments e ON e.id=j."experimentId"
                    WHERE e.id=$1 AND e."datasetId"=$2 AND e."organizationId"=$3 AND e."projectId"=$4)"#)
                    .bind(id).bind(dataset_id).bind(scope.org_id()).bind(scope.project_key())
                    .fetch_one(pool).await {
                    Ok(managed) => managed,
                    Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error creating experiment"}), &headers),
                };
                if wait_for_completion {
                    return if managed {
                        completion::await_completion(pool, scope, &headers, dataset_id, id).await
                    } else {
                        native_json(StatusCode::CONFLICT,
                            json!({"error":"Existing experiment is not a managed run"}), &headers)
                    };
                }
                let (status, started_at) = if existing_status == "pending" && !managed && !matches!(target_type, Some("agent" | "agent-controller" | "workflow" | "scorer")) {
                    let update = async {
                        let mut transaction = pool.begin().await?;
                        if !super::lock_dataset_scoped(&mut transaction, dataset_id, scope).await? {
                            transaction.rollback().await?;
                            return Ok::<_, sqlx::Error>(None);
                        }
                        let started_at = sqlx::query_scalar::<_, String>(
                            "UPDATE scarlett_experiments SET status='running',\"startedAt\"=statement_timestamp() AT TIME ZONE 'UTC',\"startedAtZ\"=statement_timestamp() AT TIME ZONE 'UTC',\"updatedAt\"=statement_timestamp() AT TIME ZONE 'UTC',\"updatedAtZ\"=statement_timestamp() AT TIME ZONE 'UTC' WHERE id=$1 AND \"datasetId\"=$2 AND \"organizationId\"=$3 AND \"projectId\"=$4 AND status='pending' RETURNING to_char(\"startedAt\",'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
                        ).bind(id).bind(dataset_id).bind(scope.org_id()).bind(scope.project_key()).fetch_optional(&mut *transaction).await?;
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
                    let status = if existing_status == "cancelled" {
                        "cancelled"
                    } else if completed.is_some() {
                        "completed"
                    } else {
                        "running"
                    };
                    let results = if status != "running" {
                        match explicit_id_result_echo(
                            pool,
                            id,
                            existing_target_type.as_deref(),
                            &headers,
                            scope,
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
                        scope,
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
    let requested_pins = value.get("scorerVersions").filter(|pins| pins.is_object());
    let mut pins = match resolve_requested_pins(pool, scope, requested_pins, &headers).await {
        Ok(pins) => pins,
        Err(response) => return response,
    };
    if managed_start {
        let agent = match (target_type, target_id) {
            (Some("agent-controller"), Some("code")) => {
                match super::managed::controller_trial::admit(scope, &value, &headers) {
                    Ok(run) => Some(run),
                    Err(response) => return response,
                }
            }
            (Some("agent"), Some(id)) => {
                match super::managed::AgentRun::admit(
                    pool,
                    selections.as_deref(),
                    Some(&scope),
                    id,
                    &value,
                    &headers,
                    project_scope.as_ref(),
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
            &scope,
            &headers,
            requested_version,
            pins,
            agent,
            scoring_runtime.as_ref(),
            wait_for_completion,
        )
        .await;
    }
    let mut missing = missing_scorer_ids(&value);
    missing.retain(|id| !pins.contains_key(*id));
    if scoring_enabled
        && !missing.is_empty()
        && matches!(target_type, Some("agent" | "agent-controller" | "workflow")) {
        match published_experiment_pins(pool, scope, &missing, None).await {
            Ok(resolved) => pins.extend(resolved),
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
    let locked_version = match sqlx::query_scalar::<_, i32>(
        r#"SELECT version FROM scarlett_datasets WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3 FOR UPDATE"#,
    )
    .bind(dataset_id)
    .bind(scope.org_id())
    .bind(scope.project_key())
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
    let version = requested_version.map_or(locked_version, |version| version);
    let result = sqlx::query_as::<_, (String, Option<String>)>(
        "INSERT INTO scarlett_experiments(id,name,description,metadata,provenance,\"experimentSetId\",\"comparisonId\",\"variantId\",\"trialIndex\",\"datasetId\",\"datasetVersion\",\"targetType\",\"targetId\",\"scorerIds\",status,\"totalItems\",\"succeededCount\",\"failedCount\",\"skippedCount\",\"startedAt\",\"organizationId\",\"projectId\",\"createdAt\",\"updatedAt\",\"scorerVersions\",\"requestContext\") VALUES(COALESCE($1,gen_random_uuid()::text),$2,$3,$4::jsonb,$5::jsonb,$6,$7,$8,$9::integer,$10,$11::integer,$12,$13,$14::jsonb,'pending',$15::integer,0,0,0,NULL,$16,$17,now(),now(),$18,$19::jsonb) RETURNING id,to_char(\"startedAt\" AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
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
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind((!pins.is_empty()).then_some(Json(pins)))
    .bind(value.get("requestContext").filter(|value| value.is_object()).map(Json))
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
                    "status":"pending",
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
