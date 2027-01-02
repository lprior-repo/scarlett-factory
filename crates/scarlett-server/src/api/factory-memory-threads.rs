use super::*;
use sqlx::{Postgres, Transaction};

enum CreateThreadError {
    Storage,
    Forbidden,
    NotFound,
    BranchParticipant,
    Reserved(String),
}

pub(super) async fn create_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    agent_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let issues = create_thread_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    if let Some(key) = body
        .get("metadata")
        .and_then(|value| reserved_metadata_key(value, None))
    {
        return reserved_metadata(headers, key);
    }
    let resource_id = json_string(body, "resourceId").unwrap_or_default();
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let supplied_id = json_string(body, "threadId");
    let thread_id = supplied_id.map_or_else(generated_thread_id, str::to_owned);
    let title = json_string(body, "title").map_or("", |title| title);
    let result = create_thread_tx(pool, scope, body, &thread_id, resource_id, title).await;
    match result {
        Ok((mut thread, had_existing)) => {
            if body.get("metadata").is_none()
                && !had_existing
                && let Some(object) = thread.as_object_mut()
            {
                object.remove("metadata");
            }
            sanitize_thread(&mut thread);
            native_json(StatusCode::OK, thread, headers)
        }
        Err(CreateThreadError::Forbidden) => resource_forbidden(headers),
        Err(CreateThreadError::NotFound) => thread_not_found(headers),
        Err(CreateThreadError::BranchParticipant) => thread_exists_conflict(headers),
        Err(CreateThreadError::Reserved(key)) => reserved_metadata(headers, &key),
        Err(CreateThreadError::Storage) => storage_failure(headers),
    }
}

fn thread_exists_conflict(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":{"code":"BRANCH_MUTATION_CONFLICT","message":"A thread with the requested ID already exists."}}),
        headers,
    )
}

async fn lock_create_thread(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Option<Value>, CreateThreadError> {
    sqlx::query_scalar::<_, Value>(&format!(
        r#"SELECT jsonb_build_object('thread',{THREAD_JSON},'parent',"parentThreadId") FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#,
        THREAD_JSON = memory_api::THREAD_JSON,
    ))
    .bind(thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| CreateThreadError::Storage)
}

async fn update_create_thread_tx(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &MemoryScope,
    body: &Value,
    thread_id: &str,
    resource_id: &str,
    title: &str,
    existing: &Value,
) -> Result<Value, CreateThreadError> {
    let existing_thread = &existing["thread"];
    if existing_thread["resourceId"].as_str() != Some(resource_id) {
        return Err(CreateThreadError::Forbidden);
    }
    if existing["parent"].is_string() {
        return Err(CreateThreadError::BranchParticipant);
    }
    let descendants = sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_threads WHERE "parentThreadId"=$1 AND org_id=$2 AND project_id=$3"#,
    )
    .bind(thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| CreateThreadError::Storage)?;
    if descendants != 0 {
        return Err(CreateThreadError::BranchParticipant);
    }
    let metadata = prepared_metadata(body.get("metadata"), existing_thread.get("metadata"))
        .map_err(CreateThreadError::Reserved)?;
    let statement = format!(
        r#"UPDATE scarlett_threads SET title=$2,metadata=$3,"updatedAt"=NOW(),"updatedAtZ"=NOW()
        WHERE id=$1 AND "resourceId"=$4 AND org_id=$5 AND project_id=$6
        RETURNING {THREAD_JSON}"#,
        THREAD_JSON = memory_api::THREAD_JSON,
    );
    sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(title)
        .bind(metadata.as_ref())
        .bind(resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| CreateThreadError::Storage)?
        .ok_or(CreateThreadError::Storage)
}

async fn insert_create_thread_tx(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
    title: &str,
    metadata: Option<&Value>,
) -> Result<Option<Value>, CreateThreadError> {
    let statement = format!(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
        VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW(),$5,$6)
        ON CONFLICT (id) DO NOTHING
        RETURNING {THREAD_JSON}"#,
        THREAD_JSON = memory_api::THREAD_JSON,
    );
    sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(title)
        .bind(metadata)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| CreateThreadError::Storage)
}

async fn create_thread_tx(
    pool: &PgPool,
    scope: &MemoryScope,
    body: &Value,
    thread_id: &str,
    resource_id: &str,
    title: &str,
) -> Result<(Value, bool), CreateThreadError> {
    let mut transaction = pool.begin().await.map_err(|_| CreateThreadError::Storage)?;
    let existing = lock_create_thread(&mut transaction, scope, thread_id).await?;
    if let Some(row) = existing.as_ref() {
        let thread = update_create_thread_tx(
            &mut transaction,
            scope,
            body,
            thread_id,
            resource_id,
            title,
            row,
        )
        .await?;
        transaction
            .commit()
            .await
            .map_err(|_| CreateThreadError::Storage)?;
        return Ok((thread, true));
    }
    let metadata =
        prepared_metadata(body.get("metadata"), None).map_err(CreateThreadError::Reserved)?;
    let inserted = insert_create_thread_tx(
        &mut transaction,
        scope,
        thread_id,
        resource_id,
        title,
        metadata.as_ref(),
    )
    .await?;
    if let Some(thread) = inserted {
        transaction
            .commit()
            .await
            .map_err(|_| CreateThreadError::Storage)?;
        return Ok((thread, false));
    }
    let existing = lock_create_thread(&mut transaction, scope, thread_id).await?;
    let Some(row) = existing else {
        let foreign = sqlx::query_scalar::<_, i64>("SELECT 1 FROM scarlett_threads WHERE id=$1")
            .bind(thread_id)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| CreateThreadError::Storage)?;
        return Err(if foreign.is_some() {
            CreateThreadError::NotFound
        } else {
            CreateThreadError::Forbidden
        });
    };
    let thread = update_create_thread_tx(
        &mut transaction,
        scope,
        body,
        thread_id,
        resource_id,
        title,
        &row,
    )
    .await?;
    transaction
        .commit()
        .await
        .map_err(|_| CreateThreadError::Storage)?;
    Ok((thread, true))
}
fn generated_thread_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("memory-{nanos}")
}

pub(super) async fn update_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    agent_id: &str,
    thread_id: &str,
    query: &[QueryPair],
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let query_resource = value(query, "resourceId");
    let body_resource = json_string(body, "resourceId");
    let issues = update_thread_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let title = json_string(body, "title");
    let metadata = body.get("metadata");
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return storage_failure(headers),
    };
    let existing = match sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('resourceId',"resourceId",'metadata',metadata) FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#,
    )
    .bind(thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(Some(thread)) => thread,
        Ok(None) => return thread_not_found(headers),
        Err(_) => return storage_failure(headers),
    };
    let existing_resource = existing["resourceId"].as_str().unwrap_or_default();
    if query_resource.is_some_and(|resource| resource != existing_resource)
        || body_resource.is_some_and(|resource| resource != existing_resource)
    {
        return resource_forbidden(headers);
    }
    let metadata = if metadata.is_some() {
        match prepared_metadata(metadata, existing.get("metadata")) {
            Ok(metadata) => metadata,
            Err(key) => return reserved_metadata(headers, &key),
        }
    } else {
        None
    };
    let result = sqlx::query_scalar::<_, Value>(
        r#"UPDATE scarlett_threads SET title=COALESCE($2,title), metadata=CASE WHEN $3::boolean THEN $4::jsonb ELSE metadata END,
             "updatedAt"=NOW(), "updatedAtZ"=NOW()
           WHERE id=$1 AND "resourceId"=$5 AND org_id=$6 AND project_id=$7
           RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#,
    )
    .bind(thread_id)
    .bind(title)
    .bind(metadata.is_some())
    .bind(metadata.as_ref())
    .bind(existing_resource)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&mut *transaction)
    .await;
    match result {
        Ok(Some(mut thread)) => match transaction.commit().await {
            Ok(()) => {
                sanitize_thread(&mut thread);
                native_json(StatusCode::OK, thread, headers)
            }
            Err(_) => storage_failure(headers),
        },
        Ok(None) => resource_forbidden(headers),
        Err(_) => storage_failure(headers),
    }
}

#[derive(Clone, Copy)]
enum ThreadMutationError {
    Storage,
    DeleteConflict,
    TransferConflict,
    Forbidden,
}

fn mutation_conflict(headers: &axum::http::HeaderMap, message: &'static str) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":{"code":"BRANCH_MUTATION_CONFLICT","message":message}}),
        headers,
    )
}

pub(super) async fn delete_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    owner: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let result = async {
        let mut transaction = pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await
            .map_err(|_| ThreadMutationError::Storage)?;
        let thread = sqlx::query_scalar::<_, String>(
            r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 AND ($2::text IS NULL OR "resourceId"=$2) AND org_id=$3 AND project_id=$4 FOR UPDATE"#,
        )
        .bind(thread_id)
        .bind(owner)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        if thread.is_none() {
            return Ok(false);
        }
        let children = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM scarlett_threads WHERE "parentThreadId"=$1 AND org_id=$2 AND project_id=$3"#,
        )
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        if children != 0 {
            return Err(ThreadMutationError::DeleteConflict);
        }
        let deleted = sqlx::query(
            r#"DELETE FROM scarlett_threads WHERE id=$1 AND ($2::text IS NULL OR "resourceId"=$2) AND org_id=$3 AND project_id=$4"#,
        )
        .bind(thread_id)
        .bind(owner)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?
        .rows_affected();
        if deleted == 0 {
            return Ok(false);
        }
        sqlx::query("DELETE FROM scarlett_messages WHERE thread_id=$1 AND org_id=$2 AND project_id=$3")
            .bind(thread_id)
            .bind(scope.org_id())
            .bind(scope.project_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        sqlx::query(r#"DELETE FROM scarlett_thread_state WHERE "threadId"=$1 AND org_id=$2 AND project_id=$3"#)
            .bind(thread_id)
            .bind(scope.org_id())
            .bind(scope.project_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        sqlx::query(r#"DELETE FROM scarlett_observational_memory WHERE "threadId"=$1 AND org_id=$2 AND project_id=$3"#)
            .bind(thread_id)
            .bind(scope.org_id())
            .bind(scope.project_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        transaction.commit().await.map_err(|_| ThreadMutationError::Storage)?;
        Ok::<bool, ThreadMutationError>(deleted > 0)
    }
    .await;
    match result {
        Ok(true) => native_json(StatusCode::OK, json!({"result":"Thread deleted"}), headers),
        Ok(false) => thread_not_found(headers),
        Err(ThreadMutationError::DeleteConflict) => {
            mutation_conflict(headers, "A thread with branches cannot be deleted.")
        }
        Err(ThreadMutationError::TransferConflict) => {
            mutation_conflict(headers, "A branch lineage member cannot change resources.")
        }
        Err(ThreadMutationError::Forbidden) => resource_forbidden(headers),
        Err(ThreadMutationError::Storage) => storage_failure(headers),
    }
}

fn transfer_body_issues(body: &Value) -> Option<Vec<Value>> {
    let Some(object) = body.as_object() else {
        return Some(vec![json!({"field":"root","message":"Expected an object"})]);
    };
    let mut issues = object
        .keys()
        .filter(|key| key.as_str() != "resourceId")
        .map(|key| json!({"field":key,"message":"Unrecognized key"}))
        .collect::<Vec<_>>();
    match body.get("resourceId") {
        Some(Value::String(resource_id)) if !resource_id.is_empty() => {}
        Some(Value::String(_)) => {
            issues.push(json!({"field":"resourceId","message":"Expected a non-empty string"}))
        }
        _ => issues.push(json!({"field":"resourceId","message":"Expected a string"})),
    }
    (!issues.is_empty()).then_some(issues)
}

pub(super) async fn transfer_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    query_resource: Option<&str>,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    if let Some(issues) = transfer_body_issues(body) {
        return invalid_request_body(headers, issues);
    }
    let Some(resource_id) = json_string(body, "resourceId") else {
        return invalid_request_body(
            headers,
            vec![json!({"field":"resourceId","message":"Expected a string"})],
        );
    };
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| ThreadMutationError::Storage)?;
        let source = sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>, Value)>(&format!(
            r#"SELECT "resourceId","parentThreadId","branchPointMessageId","branchPointCreatedAt","branchCreatedAt",{} FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#,
            memory_api::THREAD_JSON,
        ))
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        let Some((source_resource, parent, branch_point, branch_point_created, branch_created, current)) = source else {
            return Ok::<Option<Value>, ThreadMutationError>(None);
        };
        // A pending branch is one whose four branch columns are only partly
        // populated: branch_thread writes all four in one INSERT and the 0201
        // backfill sets all four from one metadata blob, so a partial row can
        // only be a half-written branch. It is invisible to the parent/children
        // checks below, so answer 404 before it can break lineage.
        let branch_fields = [parent.is_some(), branch_point.is_some(), branch_point_created.is_some(), branch_created.is_some()];
        if branch_fields.iter().any(|set| *set) && !branch_fields.iter().all(|set| *set) {
            return Ok::<Option<Value>, ThreadMutationError>(None);
        }
        if query_resource.is_some_and(|resource| resource != source_resource) {
            return Err(ThreadMutationError::Forbidden);
        }
        if source_resource == resource_id {
            transaction.commit().await.map_err(|_| ThreadMutationError::Storage)?;
            return Ok(Some(current));
        }
        let children = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM scarlett_threads WHERE "parentThreadId"=$1 AND org_id=$2 AND project_id=$3"#,
        )
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        if parent.is_some() || children != 0 {
            return Err(ThreadMutationError::TransferConflict);
        }
        let thread = sqlx::query_scalar::<_, Value>(&format!(
            r#"UPDATE scarlett_threads SET "resourceId"=$2, "updatedAt"=NOW(), "updatedAtZ"=NOW() WHERE id=$1 AND org_id=$3 AND project_id=$4
               RETURNING {THREAD_JSON}"#,
            THREAD_JSON = memory_api::THREAD_JSON,
        ))
        .bind(thread_id)
        .bind(resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        sqlx::query(r#"UPDATE scarlett_messages SET "resourceId"=$1 WHERE thread_id=$2 AND "resourceId"=$3 AND org_id=$4 AND project_id=$5"#)
            .bind(resource_id)
            .bind(thread_id)
            .bind(&source_resource)
            .bind(scope.org_id())
            .bind(scope.project_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        sqlx::query(r#"UPDATE scarlett_observational_memory SET "resourceId"=$1
            WHERE scope='thread' AND "threadId"=$2 AND "resourceId"=$3 AND org_id=$4 AND project_id=$5"#)
            .bind(resource_id)
            .bind(thread_id)
            .bind(&source_resource)
            .bind(scope.org_id())
            .bind(scope.project_id())
        .execute(&mut *transaction)
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        crate::units::factory_scarlett_api_agent_controller::tool_grants::delete_for_transfer(
            &mut *transaction,
            &source_resource,
            thread_id,
        )
        .await
        .map_err(|_| ThreadMutationError::Storage)?;
        transaction.commit().await.map_err(|_| ThreadMutationError::Storage)?;
        Ok(Some(thread))
    }
    .await;
    match result {
        Ok(Some(mut thread)) => {
            sanitize_thread(&mut thread);
            native_json(StatusCode::OK, thread, headers)
        }
        Ok(None) => thread_not_found(headers),
        Err(ThreadMutationError::Forbidden) => resource_forbidden(headers),
        Err(ThreadMutationError::DeleteConflict) => {
            mutation_conflict(headers, "A thread with branches cannot be deleted.")
        }
        Err(ThreadMutationError::TransferConflict) => {
            mutation_conflict(headers, "A branch lineage member cannot change resources.")
        }
        Err(ThreadMutationError::Storage) => storage_failure(headers),
    }
}

fn clone_body_issues(body: &Value) -> Option<Vec<Value>> {
    let Some(object) = body.as_object() else {
        return Some(vec![json!({"field":"root","message":"Expected an object"})]);
    };
    let mut issues = object
        .keys()
        .filter(|key| {
            !["newThreadId", "resourceId", "title", "metadata", "options"].contains(&key.as_str())
        })
        .map(|key| json!({"field":key,"message":"Unrecognized key"}))
        .collect::<Vec<_>>();
    for field in ["newThreadId", "resourceId", "title"] {
        if body.get(field).is_some_and(|value| !value.is_string()) {
            issues.push(json!({"field":field,"message":"Expected a string"}));
        }
    }
    if body.get("metadata").is_some_and(|value| !value.is_object()) {
        issues.push(json!({"field":"metadata","message":"Expected an object"}));
    }
    if json_string(body, "resourceId") == Some("") {
        issues.push(issue("resourceId", "Expected a non-empty string"));
    }
    if let Some(options) = body.get("options") {
        if let Some(options_object) = options.as_object() {
            for key in options_object.keys().filter(|key| {
                ![
                    "messageLimit",
                    "contextWindowOnly",
                    "messageFilter",
                    "includeObservationalMemory",
                ]
                .contains(&key.as_str())
            }) {
                issues.push(json!({"field":format!("options.{key}"),"message":"Unrecognized key"}));
            }
            if options
                .get("includeObservationalMemory")
                .is_some_and(|value| !value.is_boolean())
            {
                issues.push(json!({"field":"options.includeObservationalMemory","message":"Expected a boolean"}));
            }
            if options.get("messageLimit").is_some_and(|value| {
                value.as_f64().is_none_or(|limit| {
                    limit > 0.0 && (limit.fract() != 0.0 || limit >= i64::MAX as f64)
                })
            }) {
                issues.push(json!({"field":"options.messageLimit","message":"Expected a numeric limit with a whole number when positive"}));
            }
            if options
                .get("contextWindowOnly")
                .is_some_and(|value| !value.is_boolean())
            {
                issues.push(
                    json!({"field":"options.contextWindowOnly","message":"Expected a boolean"}),
                );
            } else if options["contextWindowOnly"].as_bool() == Some(true)
                && (options.get("messageFilter").is_some() || options.get("messageLimit").is_some())
            {
                issues.push(json!({"field":"options.contextWindowOnly","message":"Cannot be combined with messageFilter or messageLimit"}));
            }
            if let Some(filter) = options.get("messageFilter") {
                if let Some(filter_object) = filter.as_object() {
                    for key in filter_object.keys().filter(|key| {
                        !["startDate", "endDate", "messageIds"].contains(&key.as_str())
                    }) {
                        issues.push(json!({"field":format!("options.messageFilter.{key}"),"message":"Unrecognized key"}));
                    }
                    for field in ["startDate", "endDate"] {
                        if filter.get(field).is_some_and(|value| {
                            value
                                .as_str()
                                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                                .is_none()
                        }) {
                            issues.push(json!({"field":format!("options.messageFilter.{field}"),"message":"Expected a date-time"}));
                        }
                    }
                    if filter.get("messageIds").is_some_and(|value| {
                        !value
                            .as_array()
                            .is_some_and(|ids| ids.iter().all(Value::is_string))
                    }) {
                        issues.push(json!({"field":"options.messageFilter.messageIds","message":"Expected an array of strings"}));
                    }
                } else {
                    issues.push(
                        json!({"field":"options.messageFilter","message":"Expected an object"}),
                    );
                }
            }
        } else {
            issues.push(json!({"field":"options","message":"Expected an object"}));
        }
    }
    (!issues.is_empty()).then_some(issues)
}

pub(super) async fn clone_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    owner: Option<&str>,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    if let Some(issues) = clone_body_issues(body) {
        return invalid_request_body(headers, issues);
    }
    let options = &body["options"];
    let filter = &options["messageFilter"];
    let message_ids = filter["messageIds"].as_array().map(|ids| {
        ids.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    let start_date = filter["startDate"]
        .as_str()
        .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
        .map(|date| date.with_timezone(&chrono::Utc));
    let end_date = filter["endDate"]
        .as_str()
        .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
        .map(|date| date.with_timezone(&chrono::Utc));
    let message_limit = options["messageLimit"]
        .as_f64()
        .filter(|limit| *limit > 0.0)
        .map(|limit| limit as i64);
    // newThreadId is this route's request key: a repeat with it cannot make a second copy. Without
    // it every call is a new clone, since cloning one thread twice on purpose looks the same.
    let supplied_new_id = json_string(body, "newThreadId");
    let new_id = supplied_new_id.map_or_else(generated_thread_id, str::to_owned);
    let metadata = match prepared_metadata(body.get("metadata"), None) {
        Ok(metadata) => metadata,
        Err(key) => return reserved_metadata(headers, &key),
    };
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| CloneThreadError::Storage)?;
        let source_resource = sqlx::query_scalar::<_, String>(
            r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 AND ($2::text IS NULL OR "resourceId"=$2) AND org_id=$3 AND project_id=$4 FOR SHARE"#,
        )
        .bind(thread_id)
        .bind(owner)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| CloneThreadError::Storage)?;
        let Some(source_resource) = source_resource else {
            return Ok::<Option<Value>, CloneThreadError>(None);
        };
        if supplied_new_id.is_some() {
            let destination = sqlx::query_scalar::<_, i64>(
                "SELECT 1 FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3",
            )
            .bind(&new_id)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| CloneThreadError::Storage)?;
            if destination.is_some() {
                return Err(CloneThreadError::DestinationExists);
            }
        }
        let context_window_only = options["contextWindowOnly"].as_bool() == Some(true);
        let include_observation = options["includeObservationalMemory"].as_bool() != Some(false);
        let partial_copy = filter.is_object()
            || options["messageLimit"].as_f64().is_some_and(|limit| limit != 0.0);
        let observation = if context_window_only || (include_observation && !partial_copy) {
            super::clone_om::active_thread_om_snapshot(
                &mut transaction, scope, thread_id, &source_resource,
            ).await.map_err(|_| CloneThreadError::Storage)?
        } else {
            None
        };
        let context_watermark = if context_window_only {
            observation.as_ref().and_then(|record| record.last_observed_at_ms)
                .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
        } else {
            None
        };
        let reachable = super::branch::reachable_messages_tx(&mut transaction, scope, thread_id)
            .await
            .map_err(|_| CloneThreadError::Storage)?;
        let mut selected = reachable
            .into_iter()
            .filter(|message| {
                let id = message["id"].as_str().unwrap_or_default();
                if message_ids.as_ref().is_some_and(|ids| !ids.iter().any(|selected| selected == id)) {
                    return false;
                }
                let created = message["createdAt"]
                    .as_str()
                    .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
                    .map(|date| date.with_timezone(&chrono::Utc));
                if start_date.is_some_and(|start| created.is_none_or(|created| created < start))
                    || end_date.is_some_and(|end| created.is_none_or(|created| created > end))
                    || context_watermark.is_some_and(|watermark| {
                        created.is_none_or(|created| {
                            created.timestamp_millis() <= watermark.timestamp_millis()
                        })
                    })
                {
                    return false;
                }
                true
            })
            .collect::<Vec<_>>();
        if let Some(limit) = message_limit
            && selected.len() > limit as usize
        {
            selected.drain(..selected.len() - limit as usize);
        }
        let selected_ids = selected
            .iter()
            .filter_map(|message| message["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let mut cloned = sqlx::query_scalar::<_, Value>(
            r#"WITH selected AS MATERIALIZED (
                   SELECT m.id AS old_id, m.thread_id, m.content, m.role, m.type,
                          m."createdAt", m."createdAtZ"
                   FROM scarlett_messages m
                   WHERE m.id=ANY($7) AND m.org_id=$8 AND m.project_id=$9
                   ORDER BY COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC'),m.id
               ), copied AS MATERIALIZED (
                   SELECT old_id,gen_random_uuid()::text AS new_id,thread_id,content,role,type,"createdAt","createdAtZ"
                   FROM selected
               ), new_thread AS (
                   INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
                   SELECT $3,COALESCE($4,$2),COALESCE(NULLIF($5,''),'Clone of ' || source.title),
                     CASE WHEN jsonb_typeof(source.metadata->'workingMemory')='string'
                       THEN jsonb_build_object('workingMemory',source.metadata->'workingMemory')
                       ELSE '{}'::jsonb END || COALESCE($6,'{}'::jsonb) || jsonb_build_object('clone',jsonb_strip_nulls(jsonb_build_object(
                       'sourceThreadId',$1,'clonedAt',NOW(),
                       'lastMessageId',(SELECT old_id FROM copied ORDER BY COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC') DESC,old_id DESC LIMIT 1)
                     ))),NOW(),NOW(),NOW(),NOW(),$8,$9
                   FROM scarlett_threads source WHERE source.id=$1 AND source.org_id=$8 AND source.project_id=$9
                   ON CONFLICT (id) DO NOTHING
                   RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,
                       'createdAt',"createdAtZ",'updatedAt',"updatedAtZ") AS thread
               ), inserted AS (
                   INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId",org_id,project_id)
                   SELECT copied.new_id,$3,copied.content,copied.role,copied.type,copied."createdAt",copied."createdAtZ",COALESCE($4,$2),$8,$9
                   FROM copied CROSS JOIN new_thread
                   RETURNING id
               )
               SELECT jsonb_build_object(
                   'thread',new_thread.thread,
                   'idMap',COALESCE(jsonb_object_agg(copied.old_id,copied.new_id)
                       FILTER (WHERE copied.old_id IS NOT NULL),'{}'::jsonb),
                   'clonedMessages',COALESCE(jsonb_agg(jsonb_build_object(
                       'id',copied.new_id,'content',copied.content,
                       'role',copied.role,'type',copied.type,
                       'createdAt',to_char(COALESCE(copied."createdAtZ" AT TIME ZONE 'UTC',copied."createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                       'threadId',$3,'resourceId',COALESCE($4,$2)
                   ) ORDER BY COALESCE(copied."createdAtZ",copied."createdAt" AT TIME ZONE 'UTC'),copied.old_id)
                     FILTER (WHERE copied.old_id IS NOT NULL),'[]'::jsonb)
               )
               FROM new_thread LEFT JOIN copied ON TRUE LEFT JOIN inserted ON inserted.id=copied.new_id
               GROUP BY new_thread.thread"#,
        )
        .bind(thread_id)
        .bind(&source_resource)
        .bind(&new_id)
        .bind(json_string(body, "resourceId"))
        .bind(json_string(body, "title"))
        .bind(metadata.as_ref())
        .bind(selected_ids.as_deref())
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| CloneThreadError::Storage)?;
        if cloned.is_none() {
            return Err(classify_clone_destination(&mut transaction, scope, &new_id).await?);
        }
        if let Some(value) = cloned.as_mut().and_then(Value::as_object_mut) {
            let id_map = value.remove("idMap").ok_or(CloneThreadError::Storage)?;
            if include_observation
                && let Some(observation) = observation
            {
                    super::clone_om::clone_active_thread_om(
                        &mut transaction,
                        scope,
                        &observation,
                    &new_id,
                    json_string(body, "resourceId").unwrap_or(&source_resource),
                    &id_map,
                ).await.map_err(|_| CloneThreadError::Storage)?;
            }
        }
        transaction.commit().await.map_err(|_| CloneThreadError::Storage)?;
        Ok(cloned)
    }
    .await;
    match result {
        Ok(Some(mut cloned)) => {
            if let Some(messages) = cloned
                .get_mut("clonedMessages")
                .and_then(Value::as_array_mut)
            {
                for message in messages {
                    if let Some(content) = message.get_mut("content")
                        && let Some(raw) = content.as_str()
                    {
                        *content = serde_json::from_str(raw)
                            .unwrap_or_else(|_| Value::String(raw.to_owned()));
                    }
                    if matches!(
                        message.get("type").and_then(Value::as_str),
                        None | Some("v2")
                    ) && let Some(object) = message.as_object_mut()
                    {
                        object.remove("type");
                    }
                }
            }
            if let Some(thread) = cloned.get_mut("thread") {
                sanitize_thread(thread);
            }
            native_json(StatusCode::OK, cloned, headers)
        }
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Source thread not found"}),
            headers,
        ),
        Err(CloneThreadError::DestinationExists) => thread_exists_conflict(headers),
        Err(CloneThreadError::NotFound) => thread_not_found(headers),
        Err(CloneThreadError::Storage) => storage_failure(headers),
    }
}

async fn classify_clone_destination(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &MemoryScope,
    new_id: &str,
) -> Result<CloneThreadError, CloneThreadError> {
    let visible = sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3",
    )
    .bind(new_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| CloneThreadError::Storage)?;
    if visible.is_some() {
        return Ok(CloneThreadError::DestinationExists);
    }
    let foreign = sqlx::query_scalar::<_, i64>("SELECT 1 FROM scarlett_threads WHERE id=$1")
        .bind(new_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(|_| CloneThreadError::Storage)?;
    Ok(if foreign.is_some() {
        CloneThreadError::NotFound
    } else {
        CloneThreadError::Storage
    })
}

enum CloneThreadError {
    Storage,
    DestinationExists,
    NotFound,
}
