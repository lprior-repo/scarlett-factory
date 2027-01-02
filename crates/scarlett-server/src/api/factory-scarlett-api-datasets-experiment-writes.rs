use super::super::super::observability_trace_delete;
use super::*;

#[path = "factory-scarlett-api-datasets-result-review.rs"]
mod result_review;
#[path = "factory-scarlett-api-datasets-submission.rs"]
mod submission;
#[path = "factory-scarlett-api-datasets-submitted-scores.rs"]
mod submitted_scores;

const TRACE_DELETE_CHUNK: usize = 100;

fn experiment_patch_issues(value: &Value) -> Vec<Value> {
    let Some(fields) = value.as_object() else {
        return vec![json!({
            "field":"root",
            "message":format!("Invalid input: expected object, received {}", json_type_name(Some(value)))
        })];
    };
    fields
        .iter()
        .filter_map(|(field, item)| {
            let expected = match field.as_str() {
                "name" if item.is_string() => return None,
                "description" if item.is_string() || item.is_null() => return None,
                "metadata" if item.is_object() => return None,
                "name" | "description" => "string",
                "metadata" => "record",
                _ => return Some(json!({"field":field,"message":"Unrecognized key"})),
            };
            Some(json!({
                "field":field,
                "message":format!("Invalid input: expected {expected}, received {}", json_type_name(Some(item)))
            }))
        })
        .collect()
}

pub(in super::super) async fn update_experiment(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let issues = experiment_patch_issues(&value);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let updated = async {
        let mut transaction = pool.begin().await?;
        if !lock_dataset(&mut transaction, dataset_id).await? {
            transaction.rollback().await?;
            return Ok::<_, sqlx::Error>(None);
        }
        let exists = sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2 AND (\"organizationId\" IS NULL OR \"organizationId\"=$3) AND (\"projectId\" IS NULL OR \"projectId\"=$4) FOR UPDATE",
        )
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .fetch_optional(&mut *transaction)
        .await?;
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
        let result = sqlx::query("UPDATE scarlett_experiments SET name=COALESCE($3,name),description=CASE WHEN $8 ? 'description' THEN $8->>'description' ELSE description END,metadata=COALESCE($5::jsonb,metadata),\"updatedAt\"=now(),\"updatedAtZ\"=now() WHERE id=$1 AND \"datasetId\"=$2 AND (\"organizationId\" IS NULL OR \"organizationId\"=$6) AND (\"projectId\" IS NULL OR \"projectId\"=$7)")
            .bind(experiment_id)
            .bind(dataset_id)
            .bind(value.get("name").and_then(Value::as_str))
            .bind(value.get("description").and_then(Value::as_str))
            .bind(json_field(&value, "metadata"))
            .bind(&scope.org_id())
            .bind(&scope.project_key())
            .bind(Json(value))
            .execute(&mut *transaction).await?;
        transaction.commit().await?;
        Ok(Some(result.rows_affected() > 0))
    }.await;
    match updated {
        Ok(Some(true)) => {
            get_dataset_experiment(pool, scope, &headers, dataset_id, experiment_id).await
        }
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

enum DeleteTarget {
    Ready(Vec<String>),
    Missing,
    Managed,
}

async fn lock_experiment_for_delete(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &StoredScope,
    dataset_id: Option<&str>,
    experiment_id: &str,
) -> sqlx::Result<DeleteTarget> {
    let owner = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "datasetId" FROM scarlett_experiments
           WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3
             AND ($4::text IS NULL OR "datasetId"=$4)"#,
    )
    .bind(experiment_id)
    .bind(&scope.org_id())
    .bind(&scope.project_key())
    .bind(dataset_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(owner) = owner else {
        return Ok(DeleteTarget::Missing);
    };
    if let Some(owner) = owner.as_deref() {
        lock_dataset(transaction, owner).await?;
    }
    let locked = sqlx::query_scalar::<_, String>(
        "SELECT id FROM scarlett_experiments WHERE id=$1 FOR UPDATE",
    )
    .bind(experiment_id)
    .fetch_optional(&mut **transaction)
    .await?;
    if locked.is_none() {
        return Ok(DeleteTarget::Missing);
    }
    let managed = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "experimentId"=$1)"#,
    )
    .bind(experiment_id)
    .fetch_one(&mut **transaction)
    .await?;
    if managed {
        return Ok(DeleteTarget::Managed);
    }
    let traces = sqlx::query_scalar::<_, String>(
        r#"SELECT DISTINCT "traceId" FROM scarlett_experiment_results
           WHERE "experimentId"=$1 AND "traceId" IS NOT NULL"#,
    )
    .bind(experiment_id)
    .fetch_all(&mut **transaction)
    .await?;
    Ok(DeleteTarget::Ready(traces))
}

pub(in super::super) async fn delete_experiment(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    dataset_id: Option<&str>,
    experiment_id: &str,
) -> Response {
    let failure = |error: &dyn std::fmt::Display| {
        tracing::error!(%error, "Could not delete dataset experiment");
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error deleting experiment"}),
            headers,
        )
    };
    let deleted = async {
        let mut transaction = pool.begin().await.map_err(|error| error.to_string())?;
        let target = lock_experiment_for_delete(&mut transaction, scope, dataset_id, experiment_id)
            .await
            .map_err(|error| error.to_string())?;
        let DeleteTarget::Ready(traces) = &target else {
            transaction
                .rollback()
                .await
                .map_err(|error| error.to_string())?;
            return Ok::<_, String>(target);
        };
        for chunk in traces.chunks(TRACE_DELETE_CHUNK) {
            observability_trace_delete::cascade_in(&mut transaction, scope, chunk).await?;
        }
        targeted_scoring::discard(&mut transaction, None, Some(experiment_id), None)
            .await
            .map_err(|error| error.to_string())?;
        sqlx::query(r#"DELETE FROM scarlett_experiment_results WHERE "experimentId"=$1"#)
            .bind(experiment_id)
            .execute(&mut *transaction)
            .await
            .map_err(|error| error.to_string())?;
        sqlx::query("DELETE FROM scarlett_experiments WHERE id=$1")
            .bind(experiment_id)
            .execute(&mut *transaction)
            .await
            .map_err(|error| error.to_string())?;
        transaction
            .commit()
            .await
            .map_err(|error| error.to_string())?;
        Ok(target)
    };
    match deleted.await {
        Ok(DeleteTarget::Ready(_)) => native_json(StatusCode::OK, json!({"success":true}), headers),
        Ok(DeleteTarget::Missing) => experiment_not_found(experiment_id, headers),
        Ok(DeleteTarget::Managed) => managed_conflict(headers),
        Err(error) => failure(&error),
    }
}

fn managed_conflict(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":"Managed experiments are controlled by the durable worker"}),
        headers,
    )
}

pub(in super::super) async fn submit_result(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let (headers, mut body) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let issues = submission::normalize(&mut body);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let item_id = body
        .get("itemId")
        .and_then(Value::as_str)
        .unwrap_or_default();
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
            "SELECT \"targetType\",\"targetId\",status,\"datasetVersion\",\"totalItems\",\"organizationId\",\"projectId\" FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2 AND (\"organizationId\" IS NULL OR \"organizationId\"=$3) AND (\"projectId\" IS NULL OR \"projectId\"=$4) FOR UPDATE",
        )
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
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
                organization_id,
                project_id,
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
                    user_id: scope.user_id(),
                    org_id: scope.org_id(),
                    project_id: Some(scope.project_key()),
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

struct ExperimentResultDefaults {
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

pub(in super::super) async fn finalize_experiment(
    pool: &PgPool,
    scope: &StoredScope,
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
        let owned = sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2 AND (\"organizationId\" IS NULL OR \"organizationId\"=$3) AND (\"projectId\" IS NULL OR \"projectId\"=$4) FOR UPDATE",
        )
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .fetch_optional(&mut *transaction)
        .await?;
        if owned.is_none() {
            transaction.rollback().await?;
            return Ok::<_, sqlx::Error>(Some(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {experiment_id}")}),
                headers,
            )));
        }
        let managed = sqlx::query_scalar::<_, bool>(r#"SELECT EXISTS(SELECT 1 FROM scarlett_dataset_run_jobs WHERE "datasetId"=$1 AND "experimentId"=$2)"#)
            .bind(dataset_id).bind(experiment_id).fetch_one(&mut *transaction).await?;
        if managed {
            return Ok::<_, sqlx::Error>(Some(native_json(StatusCode::CONFLICT, json!({"error":"Managed experiments are finalized by the durable worker"}), headers)));
        }
        sqlx::query("WITH item_outcomes AS (SELECT \"itemId\",bool_or(error IS NULL) AS succeeded FROM scarlett_experiment_results WHERE \"experimentId\"=$1 GROUP BY \"itemId\"), counts AS (SELECT count(*) FILTER (WHERE succeeded)::integer AS succeeded,count(*) FILTER (WHERE NOT succeeded)::integer AS failed,count(*)::integer AS recorded FROM item_outcomes) UPDATE scarlett_experiments e SET status='completed',\"succeededCount\"=counts.succeeded,\"failedCount\"=counts.failed,\"skippedCount\"=GREATEST(0,e.\"totalItems\"-counts.recorded),\"completedAt\"=now() AT TIME ZONE 'UTC',\"completedAtZ\"=now(),\"updatedAt\"=now() AT TIME ZONE 'UTC',\"updatedAtZ\"=now() FROM counts WHERE e.id=$1 AND e.\"datasetId\"=$2 AND (e.\"organizationId\" IS NULL OR e.\"organizationId\"=$3) AND (e.\"projectId\" IS NULL OR e.\"projectId\"=$4) AND e.status NOT IN ('completed','failed')")
            .bind(experiment_id)
            .bind(dataset_id)
            .bind(&scope.org_id())
            .bind(&scope.project_key())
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
    get_dataset_experiment(pool, scope, headers, dataset_id, experiment_id).await
}

pub(in super::super) async fn update_experiment_result(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
) -> Response {
    match sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM scarlett_experiments e JOIN scarlett_datasets d ON d.id=e.\"datasetId\"
         WHERE e.id=$1 AND e.\"datasetId\"=$2
         AND (e.\"organizationId\" IS NULL OR e.\"organizationId\"=$3)
         AND (e.\"projectId\" IS NULL OR e.\"projectId\"=$4)
         AND (d.\"organizationId\" IS NULL OR d.\"organizationId\"=$3)
         AND (d.\"projectId\" IS NULL OR d.\"projectId\"=$4)",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .bind(&scope.org_id())
    .bind(&scope.project_key())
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
    let issues = review_patch_issues(&patch);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let result = result_review::persist_result_review(
        pool,
        dataset_id,
        experiment_id,
        result_id,
        &scope.org_id(),
        &scope.project_key(),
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

fn review_patch_issues(patch: &Value) -> Vec<Value> {
    if !patch.is_object() {
        return vec![json!({
            "field":"root",
            "message":format!("Invalid input: expected object, received {}", json_type_name(Some(patch)))
        })];
    }
    let mut issues = Vec::new();
    if patch.get("status").is_some_and(|status| {
        !status.is_null()
            && !matches!(
                status.as_str(),
                Some("needs-review" | "reviewed" | "complete")
            )
    }) {
        issues.push(json!({
            "field":"status",
            "message":"Invalid option: expected one of \"needs-review\"|\"reviewed\"|\"complete\""
        }));
    }
    if patch.get("tags").is_some() {
        issues.extend(string_list(patch, "tags").err());
    }
    if let Some(comment) = patch
        .get("comment")
        .filter(|comment| !comment.is_null() && !comment.is_string())
    {
        issues.push(json!({
            "field":"comment",
            "message":format!("Invalid input: expected string, received {}", json_type_name(Some(comment)))
        }));
    }
    issues
}
