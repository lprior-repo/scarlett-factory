use super::*;

pub(super) async fn dataset_items(
    pool: &PgPool,
    headers: &HeaderMap,
    id: &str,
    query: &str,
) -> Response {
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
    let (page, per_page) = page_window(query, 10);
    let (sort_column, direction) = match parse_order_by(query, &["createdAt", "updatedAt"], headers)
    {
        Ok(order) => order.unwrap_or(("createdAt", "DESC")),
        Err(response) => return response,
    };
    let order = format!("i.\"{sort_column}\" {direction},i.id COLLATE \"C\" ASC");
    let offset = page.saturating_mul(per_page);
    let search = query_value(query, "search")
        .filter(|value| !value.is_empty())
        .map(|term| format!("%{term}%"));
    let result = sqlx::query_as::<_, (Value, i64)>(&r#"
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
            ORDER BY {ORDER}),'[]'::jsonb),
            (SELECT count(*) FROM filtered)
        FROM (SELECT * FROM filtered i ORDER BY {ORDER} LIMIT $4 OFFSET $5) i
    "#.replace("{ORDER}", &order))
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

pub(super) async fn get_item(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    item_id: &str,
) -> Response {
    match sqlx::query_scalar::<_,Value>("SELECT CASE WHEN i.metadata->>'__purged'='true' THEN (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\",'input',i.input,'groundTruth',i.\"groundTruth\",'expectedTrajectory',i.\"expectedTrajectory\",'toolMocks',i.\"toolMocks\",'unmockedToolPolicy',i.\"unmockedToolPolicy\",'scorerIds',i.\"scorerIds\",'requestContext',i.\"requestContext\",'source',i.source) ELSE (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") END FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\" IS NULL AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).fetch_optional(pool).await {
        Ok(Some(mut value)) => {
            redact_item_ownership(&mut value);
            native_json(StatusCode::OK, value, headers)
        }
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item not found: {item_id}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting dataset item"}), headers),
    }
}

pub(super) async fn delete_item(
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
        return dataset_not_found(headers);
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

fn item_patch_issue(patch: &Value) -> Option<Value> {
    if !patch.is_object() {
        return Some(json!({
            "field":"root",
            "message":format!("Invalid input: expected object, received {}", json_type_name(Some(patch)))
        }));
    }
    if let Some(version) = patch.get("expectedItemVersion") {
        let message = match (version.as_i64(), version.is_number()) {
            (Some(version), _) if version > 0 => None,
            (Some(_), _) => Some("Too small: expected number to be >0".to_owned()),
            (None, true) => Some("Invalid input: expected int, received number".to_owned()),
            (None, false) => Some(format!(
                "Invalid input: expected number, received {}",
                json_type_name(Some(version))
            )),
        };
        if let Some(message) = message {
            return Some(json!({"field":"expectedItemVersion","message":message}));
        }
    }
    for (field, valid, expected) in [
        (
            "requestContext",
            Value::is_object as fn(&Value) -> bool,
            "record",
        ),
        ("metadata", Value::is_object, "record"),
        ("source", Value::is_object, "object"),
        ("toolMocks", Value::is_array, "array"),
    ] {
        if let Some(item) = patch.get(field)
            && !valid(item)
        {
            return Some(json!({
                "field":field,
                "message":format!("Invalid input: expected {expected}, received {}", json_type_name(Some(item)))
            }));
        }
    }
    if patch
        .get("unmockedToolPolicy")
        .is_some_and(|policy| !matches!(policy.as_str(), Some("allow" | "deny")))
    {
        return Some(json!({
            "field":"unmockedToolPolicy",
            "message":"Invalid option: expected one of \"allow\"|\"deny\""
        }));
    }
    patch
        .get("scorerIds")
        .filter(|ids| !ids.is_null())
        .and_then(|_| string_list(patch, "scorerIds").err())
}

pub(super) async fn update_item(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    item_id: &str,
) -> Response {
    let (headers, patch) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if let Some(issue) = item_patch_issue(&patch) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[issue]}),
            &headers,
        );
    }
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
            json!({"error":"Dataset not found"}),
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
                json!({"error":"Dataset not found"}),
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
    if let Some(expected) = patch.get("expectedItemVersion").and_then(Value::as_i64) {
        let current = sqlx::query_scalar::<_, i32>(
            r#"SELECT "datasetVersion" FROM scarlett_dataset_items
               WHERE id=$1 AND "datasetId"=$2 AND "validTo" IS NULL AND NOT "isDeleted""#,
        )
        .bind(item_id)
        .bind(dataset_id)
        .fetch_one(&mut *transaction)
        .await;
        match current {
            Ok(current) if i64::from(current) == expected => {}
            Ok(current) => {
                return native_json(
                    StatusCode::CONFLICT,
                    json!({"error":format!("Dataset item {item_id} changed from version {expected} to {current}. Review the latest version before saving.")}),
                    &headers,
                );
            }
            Err(error) => {
                tracing::error!(%error, "Could not read the dataset item version");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error updating dataset item"}),
                    &headers,
                );
            }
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
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"error":"Dataset not found"}), &headers),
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
    let updated = sqlx::query_scalar::<_, Value>("INSERT INTO scarlett_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"organizationId\",\"projectId\",\"validTo\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") SELECT i.id,i.\"datasetId\",$3,i.\"externalId\",i.\"organizationId\",i.\"projectId\",NULL,false,COALESCE($4::jsonb,i.input),COALESCE($5::jsonb,i.\"groundTruth\"),COALESCE($6::jsonb,i.\"requestContext\"),COALESCE($7::jsonb,i.metadata),COALESCE($8::jsonb,i.source),COALESCE($9::jsonb,i.\"expectedTrajectory\"),COALESCE($10::jsonb,i.\"toolMocks\"),COALESCE($11,i.\"unmockedToolPolicy\"),CASE WHEN $13 THEN NULL ELSE COALESCE($12::jsonb,i.\"scorerIds\") END,i.\"createdAt\",now() FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"validTo\"=$3 RETURNING (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(scarlett_dataset_items)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',\"externalId\",'organizationId',\"organizationId\",'projectId',\"projectId\")")
        .bind(item_id).bind(dataset_id).bind(version).bind(bind_patch("input")).bind(bind_patch("groundTruth")).bind(bind_patch("requestContext")).bind(bind_patch("metadata")).bind(bind_patch("source")).bind(bind_patch("expectedTrajectory")).bind(bind_patch("toolMocks")).bind(patch.get("unmockedToolPolicy").and_then(Value::as_str)).bind(bind_patch("scorerIds")).bind(patch.get("scorerIds").is_some_and(Value::is_null)).fetch_optional(&mut *transaction).await;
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

pub(super) async fn purge_item(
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

pub(super) async fn list_versions(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    query: &str,
) -> Response {
    let (page, per_page) = page_window(query, 10);
    let offset = page.saturating_mul(per_page);
    match sqlx::query_as::<_, (Value, i64)>("SELECT COALESCE(jsonb_agg(to_jsonb(v)-'createdAtZ' ORDER BY v.version DESC),'[]'::jsonb),(SELECT count(*) FROM scarlett_dataset_versions WHERE \"datasetId\"=$1) FROM (SELECT * FROM scarlett_dataset_versions WHERE \"datasetId\"=$1 ORDER BY version DESC LIMIT $2 OFFSET $3) v").bind(dataset_id).bind(per_page).bind(offset).fetch_one(pool).await {
        Ok((versions, total)) => native_json(StatusCode::OK, json!({"versions":versions,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error listing dataset versions"}), headers),
    }
}

pub(super) async fn item_history(
    pool: &PgPool,
    headers: &HeaderMap,
    dataset_id: &str,
    item_id: &str,
) -> Response {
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

pub(super) async fn item_version(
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
    match sqlx::query_scalar::<_, Value>("SELECT (SELECT jsonb_object_agg(key,value) FROM jsonb_each(to_jsonb(i)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') WHERE value <> 'null'::jsonb OR key='input') || jsonb_build_object('externalId',i.\"externalId\",'organizationId',i.\"organizationId\",'projectId',i.\"projectId\") FROM scarlett_dataset_items i WHERE i.id=$1 AND i.\"datasetId\"=$2 AND i.\"datasetVersion\"<=$3 AND (i.\"validTo\" IS NULL OR i.\"validTo\">$3) AND NOT i.\"isDeleted\" ORDER BY i.\"datasetVersion\" DESC LIMIT 1").bind(item_id).bind(dataset_id).bind(version).fetch_optional(pool).await {
        Ok(Some(mut item)) => {
            redact_item_ownership(&mut item);
            native_json(StatusCode::OK, item, headers)
        }
        Ok(None) => native_json(StatusCode::NOT_FOUND, json!({"error":format!("Item {item_id} not found at version {version}")}), headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error getting item version"}), headers),
    }
}

pub(super) async fn batch_delete_items(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let ids = match string_list(&value, "itemIds") {
        Ok(ids) => ids,
        Err(issue) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[issue]}),
                &headers,
            );
        }
    };
    if ids.is_empty() {
        return native_json(
            StatusCode::OK,
            json!({"success":true,"deletedCount":0}),
            &headers,
        );
    }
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
            json!({"error":"Dataset not found"}),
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
    .bind(&ids)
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
    let deleted_count = match record_deletions(transaction, dataset_id, &ids).await {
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
