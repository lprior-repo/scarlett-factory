use super::*;
pub(super) async fn create_thread(
    pool: &PgPool,
    agent_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let issues = create_thread_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let resource_id = json_string(body, "resourceId").unwrap_or_default();
    if let Some(response) = agent_gate(pool, agent_id, headers).await {
        return response;
    }
    let thread_id = json_string(body, "threadId").map_or_else(generated_thread_id, str::to_owned);
    let title = json_string(body, "title").map_or("", |title| title);
    let metadata = body.get("metadata").unwrap_or(&Value::Null);
    let result = scarlett_memory::create_thread(
        pool,
        NewThread {
            id: &thread_id,
            resource_id: &resource_id,
            title,
            metadata,
        },
    )
    .await;
    match result {
        Ok(Some(mut thread)) => {
            if body.get("metadata").is_none()
                && let Some(object) = thread.as_object_mut()
            {
                object.remove("metadata");
            }
            native_json(StatusCode::OK, thread, headers)
        }
        Ok(None) => resource_forbidden(headers),
        Err(_) => storage_failure(headers),
    }
}
fn generated_thread_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("memory-{nanos}")
}

pub(super) async fn update_thread(
    pool: &PgPool,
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
    let existing_resource = match sqlx::query_scalar::<_, String>(
        r#"SELECT "resourceId" FROM scarlett_threads WHERE id=$1 FOR UPDATE"#,
    )
    .bind(thread_id)
    .fetch_optional(&mut *transaction)
    .await
    {
        Ok(Some(owner)) => owner,
        Ok(None) => return thread_not_found(headers),
        Err(_) => return storage_failure(headers),
    };
    if query_resource.is_some_and(|resource| resource != existing_resource)
        || body_resource.is_some_and(|resource| resource != existing_resource)
    {
        return resource_forbidden(headers);
    }
    let result = sqlx::query_scalar::<_, Value>(
        r#"UPDATE scarlett_threads SET title=COALESCE($2,title), metadata=CASE WHEN $3::boolean THEN $4::jsonb ELSE metadata END,
             "updatedAt"=NOW(), "updatedAtZ"=NOW()
           WHERE id=$1 AND "resourceId"=$5
           RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#,
    )
    .bind(thread_id)
    .bind(title)
    .bind(body.get("metadata").is_some())
    .bind(metadata)
    .bind(&existing_resource)
    .fetch_optional(&mut *transaction)
    .await;
    match result {
        Ok(Some(thread)) => match transaction.commit().await {
            Ok(()) => native_json(StatusCode::OK, thread, headers),
            Err(_) => storage_failure(headers),
        },
        Ok(None) => resource_forbidden(headers),
        Err(_) => storage_failure(headers),
    }
}

pub(super) async fn delete_thread(
    pool: &PgPool,
    thread_id: &str,
    owner: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let result = async {
        let mut transaction = pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let deleted = sqlx::query(
            r#"DELETE FROM scarlett_threads WHERE id=$1 AND ($2::text IS NULL OR "resourceId"=$2)"#,
        )
        .bind(thread_id)
        .bind(owner)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        if deleted == 0 && owner.is_some() {
            return Ok(false);
        }
        sqlx::query("DELETE FROM scarlett_messages WHERE thread_id=$1")
            .bind(thread_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok::<bool, sqlx::Error>(deleted > 0)
    }
    .await;
    match result {
        Ok(true) => native_json(StatusCode::OK, json!({"result":"Thread deleted"}), headers),
        Ok(false) => thread_not_found(headers),
        Err(_) => storage_failure(headers),
    }
}

pub(super) async fn transfer_thread(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let Some(resource_id) = json_string(body, "resourceId") else {
        return invalid_query_field(headers, "resourceId");
    };
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| ())?;
        let thread = sqlx::query_scalar::<_, Value>(
            r#"UPDATE scarlett_threads SET "resourceId"=$2, "updatedAt"=NOW(), "updatedAtZ"=NOW() WHERE id=$1
               RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',"createdAtZ",'updatedAt',"updatedAtZ")"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ())?;
        if thread.is_some() {
            sqlx::query(r#"UPDATE scarlett_messages SET "resourceId"=$1 WHERE thread_id=$2"#)
                .bind(resource_id)
                .bind(thread_id)
                .execute(&mut *transaction)
                .await
                .map_err(|_| ())?;
        }
        transaction.commit().await.map_err(|_| ())?;
        Ok::<Option<Value>, ()>(thread)
    }
    .await;
    match result {
        Ok(Some(thread)) => native_json(StatusCode::OK, thread, headers),
        Ok(None) => thread_not_found(headers),
        Err(()) => storage_failure(headers),
    }
}

pub(super) async fn clone_thread(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let new_id = json_string(body, "newThreadId").map_or_else(generated_thread_id, str::to_owned);
    let result = async {
        let mut transaction = pool.begin().await.map_err(|_| ())?;
        sqlx::query("SELECT id FROM scarlett_threads WHERE id=$1 FOR SHARE").bind(thread_id).execute(&mut *transaction).await.map_err(|_| ())?;
        let thread = sqlx::query_scalar::<_, Value>(
            r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ")
               SELECT $2,"resourceId",COALESCE(NULLIF($3,''),'Clone of ' || title),
                 COALESCE($4,'{}'::jsonb) || jsonb_build_object('clone',jsonb_build_object(
                   'sourceThreadId',$1,'clonedAt',NOW(),
                   'lastMessageId',(SELECT id FROM scarlett_messages WHERE thread_id=$1 ORDER BY "createdAt" DESC,id DESC LIMIT 1)
                 )),NOW(),NOW(),NOW(),NOW()
               FROM scarlett_threads WHERE id=$1
               RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',"createdAtZ",'updatedAt',"updatedAtZ")"#,
        )
        .bind(thread_id)
        .bind(&new_id)
        .bind(json_string(body, "title"))
        .bind(body.get("metadata"))
        .fetch_optional(&mut *transaction)
        .await
        .map_err(|_| ())?;
        let message_map = if thread.is_some() {
            sqlx::query_scalar::<_, Value>(
                r#"WITH copied AS MATERIALIZED (
                     SELECT id AS old_id,gen_random_uuid()::text AS new_id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId"
                     FROM scarlett_messages WHERE thread_id=$1
                   ), inserted AS (
                     INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
                     SELECT new_id,$2,content,role,type,"createdAt","createdAtZ","resourceId" FROM copied RETURNING id
                   )
                   SELECT COALESCE(jsonb_object_agg(copied.old_id,copied.new_id),'{}'::jsonb)
                   FROM copied JOIN inserted ON inserted.id=copied.new_id"#,
            )
            .bind(thread_id)
            .bind(&new_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| ())?
        } else {
            json!({})
        };
        transaction.commit().await.map_err(|_| ())?;
        Ok::<Option<(Value, Value)>, ()>(thread.map(|thread| (thread, message_map)))
    }
    .await;
    match result {
        Ok(Some((thread, message_id_map))) => native_json(
            StatusCode::OK,
            json!({"thread":thread,"messageIdMap":message_id_map}),
            headers,
        ),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Source thread not found"}),
            headers,
        ),
        Err(()) => storage_failure(headers),
    }
}
