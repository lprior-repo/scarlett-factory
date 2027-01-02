use super::*;
use crate::units::factory_json_schema::unsupported_schema_pattern;
use futures_util::TryStreamExt;

const FAILING_ITEM_LIMIT: usize = 10;
const MAX_PER_PAGE: i64 = 100;
const DATASET_FIELDS: [(&str, &str, bool); 10] = [
    ("name", "string", false),
    ("description", "string", false),
    ("metadata", "record", false),
    ("inputSchema", "object", true),
    ("groundTruthSchema", "object", true),
    ("requestContextSchema", "object", true),
    ("tags", "array of strings", false),
    ("targetType", "string", false),
    ("targetIds", "array of strings", false),
    ("scorerIds", "array of strings", true),
];

pub(super) async fn list_datasets(
    pool: &PgPool,
    headers: &HeaderMap,
    query: &str,
    scope: &StoredScope,
) -> Response {
    let (page, per_page) = page_window(query, 10);
    let per_page = per_page.min(MAX_PER_PAGE);
    let offset = page.saturating_mul(per_page);
    let target_type = match target_type_filter(query, headers) {
        Ok(target_type) => target_type,
        Err(response) => return response,
    };
    let target_ids = nonblank_values(query, "targetIds");
    let dataset_ids_present = has_query_key(query, "datasetIds");
    let dataset_ids = nonblank_values(query, "datasetIds");
    if dataset_ids.len() > 100 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"datasetIds","message":"Too big: expected array to have <=100 items"}]}),
            headers,
        );
    }
    let (sort_column, direction) =
        match parse_order_by(query, &["createdAt", "updatedAt", "name"], headers) {
            Ok(order) => order.unwrap_or(("createdAt", "DESC")),
            Err(response) => return response,
        };
    let order = format!("d.\"{sort_column}\" {direction},d.id");
    let sql = format!(
        "WITH filtered AS (SELECT * FROM scarlett_datasets d WHERE d.\"organizationId\"=$8 AND d.\"projectId\"=$9 AND ($1::text IS NULL OR d.\"targetType\"=$1) AND (cardinality($2::text[])=0 OR jsonb_exists_any(d.\"targetIds\",$2)) AND (NOT $3::boolean OR d.id=ANY($4))) SELECT COALESCE((SELECT jsonb_agg((SELECT jsonb_object_agg(field.key,field.value) FROM jsonb_each(to_jsonb(d)-ARRAY['createdAtZ','updatedAtZ','organizationId','projectId','candidateKey','candidateId']) AS field(key,value) WHERE field.value <> 'null'::jsonb) ORDER BY {order}) FROM (SELECT * FROM filtered d ORDER BY {order} LIMIT CASE WHEN $7::boolean THEN NULL ELSE $5 END OFFSET CASE WHEN $7::boolean THEN 0 ELSE $6 END) d),'[]'::jsonb),(SELECT count(*) FROM filtered)"
    );
    let result = sqlx::query_as::<_, (Value, i64)>(&sql)
        .bind(target_type)
        .bind(&target_ids)
        .bind(dataset_ids_present)
        .bind(&dataset_ids)
        .bind(per_page)
        .bind(offset)
        .bind(dataset_ids_present)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .fetch_one(pool)
        .await;
    match result {
        Ok((datasets, total)) => native_json(
            StatusCode::OK,
            json!({"datasets":datasets,"pagination":{"total":total,"page":if dataset_ids_present { 0 } else { page },"perPage":if dataset_ids_present { Value::Bool(false) } else { json!(per_page) },"hasMore":if dataset_ids_present { false } else { offset.saturating_add(per_page)<total}}}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing datasets"}),
            headers,
        ),
    }
}

pub(super) async fn dataset(pool: &PgPool, headers: &HeaderMap, id: &str) -> Response {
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

pub(super) async fn create_dataset(
    pool: &PgPool,
    request: Request,
    scope: &StoredScope,
) -> Response {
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
    let mut issues: Vec<Value> = validation_issue(&value, "name", "string")
        .into_iter()
        .collect();
    if issues.is_empty() {
        issues.extend(dataset_patch_issue(&value, false));
    }
    if value.get("scorerIds").is_some_and(Value::is_null) {
        issues.push(
            json!({"field":"scorerIds","message":"Invalid input: expected array, received null"}),
        );
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    if let Some(message) = unsupported_pattern(&value) {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":message}), &headers);
    }
    let result = sqlx::query("INSERT INTO scarlett_datasets(id,name,description,metadata,\"inputSchema\",\"groundTruthSchema\",\"requestContextSchema\",\"targetType\",\"targetIds\",\"scorerIds\",\"organizationId\",\"projectId\",version,\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3::jsonb,$4::jsonb,$5::jsonb,$6::jsonb,$7,$8::jsonb,$9::jsonb,$10,$11,0,now(),now()) RETURNING (SELECT jsonb_object_agg(field.key,field.value) FROM jsonb_each(to_jsonb(scarlett_datasets)-ARRAY['createdAtZ','updatedAtZ','organizationId','projectId','candidateKey','candidateId']) AS field(key,value) WHERE field.value <> 'null'::jsonb)")
        .bind(value.get("name").and_then(Value::as_str)).bind(value.get("description").and_then(Value::as_str)).bind(json_field(&value,"metadata")).bind(json_field(&value,"inputSchema")).bind(json_field(&value,"groundTruthSchema")).bind(json_field(&value,"requestContextSchema")).bind(value.get("targetType").and_then(Value::as_str)).bind(json_field(&value,"targetIds")).bind(json_field(&value,"scorerIds")).bind(&scope.org_id()).bind(&scope.project_key()).fetch_one(pool).await;
    match result {
        Ok(row) => native_json(StatusCode::OK, row.get::<Value, _>(0), &headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error creating dataset"}),
            &headers,
        ),
    }
}

fn dataset_patch_issue(value: &Value, patch: bool) -> Option<Value> {
    if !value.is_object() {
        return Some(json!({
            "field":"body",
            "message":format!("Invalid input: expected object, received {}", json_type_name(Some(value)))
        }));
    }
    for (field, expected, nullable) in DATASET_FIELDS {
        let Some(item) = value.get(field) else {
            continue;
        };
        if (nullable || patch && field == "description") && item.is_null() {
            continue;
        }
        let valid = match expected {
            "string" => item.is_string(),
            "object" | "record" => item.is_object(),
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

fn unsupported_pattern(body: &Value) -> Option<String> {
    ["inputSchema", "groundTruthSchema"]
        .into_iter()
        .filter_map(|field| body.get(field))
        .find_map(|schema| unsupported_schema_pattern(schema))
        .map(|(pattern, reason)| {
            format!(
                "Unsupported regex pattern in dataset schema: /{pattern}/ ({reason}). Dataset schema patterns are evaluated with a linear-time (RE2) engine, which does not support some syntax such as lookarounds and backreferences."
            )
        })
}

async fn items_breaking_schema_change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    dataset_id: &str,
    patch: &Value,
) -> sqlx::Result<Vec<Value>> {
    let current = item_schemas::ItemSchemas::load(transaction, dataset_id).await?;
    let Some(next) = current.changed_by(patch) else {
        return Ok(Vec::new());
    };
    let mut rows = sqlx::query_as::<_, (Value, Option<Value>)>(
        r#"SELECT input,"groundTruth" FROM scarlett_dataset_items
           WHERE "datasetId"=$1 AND "validTo" IS NULL AND NOT "isDeleted"
           ORDER BY "createdAt" DESC,id COLLATE "C""#,
    )
    .bind(dataset_id)
    .fetch(&mut **transaction);
    let mut failing = Vec::new();
    let mut index = 0_usize;
    while let Some((input, ground_truth)) = rows.try_next().await? {
        if let Some((field, errors)) = next.errors(&input, ground_truth.as_ref()) {
            let mut data = serde_json::Map::from_iter([("input".to_owned(), input)]);
            if let Some(ground_truth) = ground_truth {
                data.insert("groundTruth".to_owned(), ground_truth);
            }
            failing.push(json!({"index":index,"data":data,"field":field,"errors":errors}));
            if failing.len() == FAILING_ITEM_LIMIT {
                break;
            }
        }
        index += 1;
    }
    Ok(failing)
}

pub(super) async fn update_dataset(pool: &PgPool, request: Request, id: &str) -> Response {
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
    if let Some(issue) = dataset_patch_issue(&value, true) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[issue]}),
            &headers,
        );
    }
    if let Some(message) = unsupported_pattern(&value) {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":message}), &headers);
    }
    let failure = || {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error updating dataset"}),
            &headers,
        )
    };
    let Ok(mut transaction) = pool.begin().await else {
        return failure();
    };
    match lock_dataset(&mut transaction, id).await {
        Ok(true) => {}
        Ok(false) => return dataset_not_found(&headers),
        Err(_) => return failure(),
    }
    match items_breaking_schema_change(&mut transaction, id, &value).await {
        Ok(failing) if failing.is_empty() => {}
        Ok(failing) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error":format!("Cannot update schema: {} existing item(s) would fail validation", failing.len()),
                    "cause":{"failingItems":failing}
                }),
                &headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "Could not check dataset items against the new schema");
            return failure();
        }
    }
    let updated = sqlx::query(
        r#"UPDATE scarlett_datasets SET
            name=CASE WHEN $2 ? 'name' THEN COALESCE($2->>'name',name) ELSE name END,
            description=CASE WHEN $2 ? 'description' THEN $2->>'description' ELSE description END,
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
    .fetch_one(&mut *transaction)
    .await;
    let Ok(row) = updated else {
        return failure();
    };
    if transaction.commit().await.is_err() {
        return failure();
    }
    native_json(StatusCode::OK, row.get::<Value, _>(0), &headers)
}

pub(super) async fn delete_dataset(
    pool: &PgPool,
    headers: &HeaderMap,
    id: &str,
    scope: &StoredScope,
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
    let in_scope = match sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM scarlett_datasets WHERE id=$1 AND \"organizationId\"=$2 AND \"projectId\"=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(&scope.org_id())
    .bind(&scope.project_key())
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
        return native_json(StatusCode::OK, json!({"success":true}), headers);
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
    let del_results = sqlx::query(r#"DELETE FROM scarlett_experiment_results WHERE "experimentId" IN (SELECT id FROM scarlett_experiments WHERE "datasetId"=$1)"#)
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
