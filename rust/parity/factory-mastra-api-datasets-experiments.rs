use super::*;

pub(super) async fn create_experiment(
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
    if bytes.is_empty() {
        return empty_body_error(&headers);
    }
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
    let issues = create_experiment_body_issues(&value);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let start_requested = value.get("start").and_then(Value::as_bool) != Some(false);
    let target_type = value.get("targetType").and_then(Value::as_str);
    let target_id = value.get("targetId").and_then(Value::as_str);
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
    if start_requested
        && (target_type.is_none_or(str::is_empty) || target_id.is_none_or(str::is_empty))
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"targetType and targetId are required to start an experiment"}),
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
    if let (Some(target_type), Some(target_id)) = (target_type, target_id)
        && !target_exists(target_type, target_id)
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Target not found: {target_type} \"{target_id}\"")}),
            &headers,
        );
    }
    if start_requested {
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
                && existing_target_type.as_deref() == target_type
                && existing_target_id.as_deref() == target_id =>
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
    let missing = missing_scorer_ids(&value);
    if !missing.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Experiment scorers not found: {}", missing.join(", "))}),
            &headers,
        );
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
    .bind(value.get("scorerIds").filter(|scorers| scorers.as_array().is_some_and(|items| !items.is_empty())).map(Value::to_string))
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
pub(super) async fn list_experiment_results(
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
pub(super) async fn get_dataset_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    match sqlx::query_scalar::<_, Value>(
        "SELECT (to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata'-'name') || CASE WHEN e.name IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('name',e.name) END || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END FROM mastra_experiments e WHERE id=$1 AND \"datasetId\"=$2",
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
        return match sqlx::query_scalar::<_, Value>("SELECT COALESCE(jsonb_agg(jsonb_build_object('experimentId',\"experimentId\",'total',total,'needsReview',\"needsReview\",'reviewed',reviewed,'complete',complete)),'[]'::jsonb) FROM (SELECT \"experimentId\",COUNT(*)::int total,SUM(CASE WHEN status='needs-review' THEN 1 ELSE 0 END)::int \"needsReview\",SUM(CASE WHEN status='reviewed' THEN 1 ELSE 0 END)::int reviewed,SUM(CASE WHEN status='complete' THEN 1 ELSE 0 END)::int complete FROM mastra_experiment_results GROUP BY \"experimentId\") r").fetch_one(pool).await {
            Ok(counts) => native_json(StatusCode::OK, json!({"counts":counts}), headers),
            Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting review summary"}), headers),
        };
    }
    if method == Method::GET && segments.len() == 1 {
        let id = segments[0];
        return match sqlx::query_scalar::<_, Value>("SELECT (to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata'-'name') || CASE WHEN e.name IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('name',e.name) END || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END FROM mastra_experiments e WHERE id=$1").bind(id).fetch_optional(pool).await {
            Ok(Some(experiment)) => native_json(StatusCode::OK, experiment, headers),
            Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Experiment not found: {id}")}), headers),
            Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting experiment"}), headers),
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
        .map_or(default_per_page, |value| value)
        .max(1);
    let offset = page.saturating_mul(per_page);
    let sql = if dataset_id.is_some() {
        "SELECT COALESCE(jsonb_agg(((to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata'-'name') || CASE WHEN e.name IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('name',e.name) END || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END) ORDER BY e.\"createdAt\" DESC,e.id ASC),'[]'::jsonb),(SELECT count(*) FROM mastra_experiments WHERE \"datasetId\"=$1) FROM (SELECT * FROM mastra_experiments WHERE \"datasetId\"=$1 ORDER BY \"createdAt\" DESC,id ASC LIMIT $2 OFFSET $3) e"
    } else {
        "SELECT COALESCE(jsonb_agg(((to_jsonb(e)-'createdAtZ'-'updatedAtZ'-'startedAtZ'-'completedAtZ'-'description'-'metadata'-'name') || CASE WHEN e.name IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('name',e.name) END || CASE WHEN e.description IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('description',e.description) END || CASE WHEN e.metadata IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('metadata',e.metadata) END) ORDER BY e.\"createdAt\" DESC,e.id ASC),'[]'::jsonb),(SELECT count(*) FROM mastra_experiments) FROM (SELECT * FROM mastra_experiments ORDER BY \"createdAt\" DESC,id ASC LIMIT $1 OFFSET $2) e"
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

pub(super) async fn delete_experiment(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: Option<&str>,
    experiment_id: &str,
    query: &str,
) -> Response {
    let organization = query_value(query, "organizationId");
    let project = query_value(query, "projectId");
    let deleted = async {
        let mut transaction = pool.begin().await?;
        let row = sqlx::query(
            r#"SELECT id FROM mastra_experiments WHERE id=$1
               AND ($2::text IS NULL OR "datasetId"=$2)
               AND ($3::text IS NULL OR "organizationId"=$3)
               AND ($4::text IS NULL OR "projectId"=$4) FOR UPDATE"#,
        )
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(&organization)
        .bind(&project)
        .fetch_optional(&mut *transaction)
        .await?;
        if row.is_none() {
            return Ok::<_, sqlx::Error>(false);
        }
        sqlx::query(r#"DELETE FROM mastra_experiment_results WHERE "experimentId"=$1"#)
            .bind(experiment_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM mastra_experiments WHERE id=$1")
            .bind(experiment_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(true)
    }
    .await;
    match deleted {
        Ok(false) if dataset_id.is_some() || organization.is_none() && project.is_none() => {
            native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Experiment not found: {experiment_id}")}),
                headers,
            )
        }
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

pub(super) struct ExperimentResultDefaults {
    item_version: i32,
    organization_id: Option<String>,
    project_id: Option<String>,
    item_input: Value,
    item_ground_truth: Option<Value>,
    item_metadata: Option<Value>,
}

pub(super) async fn upsert_result(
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

pub(super) async fn finalize_experiment(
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

pub(super) async fn update_experiment_result(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    result_id: &str,
) -> Response {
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
    };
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

fn create_experiment_body_issues(value: &Value) -> Vec<Value> {
    let mut issues = Vec::new();
    if let Some(start) = value.get("start").filter(|start| !start.is_boolean()) {
        issues.push(json!({"field":"start","message":format!("Invalid input: expected boolean, received {}", json_type_name(Some(start)))}));
    }
    if value
        .get("targetType")
        .is_some_and(|target| !matches!(target.as_str(), Some("agent" | "workflow" | "scorer")))
    {
        issues.push(json!({"field":"targetType","message":"Invalid option: expected one of \"agent\"|\"workflow\"|\"scorer\""}));
    }
    if let Some(target_id) = value.get("targetId").filter(|target| !target.is_string()) {
        issues.push(json!({"field":"targetId","message":format!("Invalid input: expected string, received {}", json_type_name(Some(target_id)))}));
    }
    if let Some(scorers) = value.get("scorerIds") {
        match scorers.as_array() {
            Some(items) => {
                for (index, item) in items.iter().enumerate().filter(|(_, item)| !item.is_string()) {
                    issues.push(json!({"field":format!("scorerIds.{index}"),"message":format!("Invalid input: expected string, received {}", json_type_name(Some(item)))}));
                }
            }
            None => issues.push(json!({"field":"scorerIds","message":format!("Invalid input: expected array, received {}", json_type_name(Some(scorers)))})),
        }
    }
    if value.get("agentModel").is_some() {
        if value.get("targetType").and_then(Value::as_str) != Some("agent") {
            issues.push(json!({"field":"agentModel","message":"agentModel is only supported when targetType is \"agent\""}));
        }
        if value.get("start").and_then(Value::as_bool) == Some(false) {
            issues.push(json!({"field":"agentModel","message":"agentModel is not supported for create-only experiments (start: false)"}));
        }
    }
    issues
}

fn target_exists(target_type: &str, target_id: &str) -> bool {
    match target_type {
        "agent" => super::super::factory_mastra_api_agents::agent_is_registered(target_id),
        "workflow" => super::super::factory_mastra_api_workflows::workflow_is_registered(target_id),
        _ => super::super::factory_mastra_api_scores::scorer_is_registered(target_id),
    }
}

fn missing_scorer_ids(value: &Value) -> Vec<&str> {
    let mut missing: Vec<&str> = Vec::new();
    for id in value
        .get("scorerIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !missing.contains(&id)
            && !super::super::factory_mastra_api_scores::scorer_is_registered(id)
        {
            missing.push(id);
        }
    }
    missing
}
