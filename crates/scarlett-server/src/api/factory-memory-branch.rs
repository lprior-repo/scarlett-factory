use super::*;
use sqlx::PgPool;

const BRANCH_KEYS: [&str; 4] = [
    "parentThreadId",
    "branchPointMessageId",
    "branchPointCreatedAt",
    "branchCreatedAt",
];

fn branch_error(headers: &axum::http::HeaderMap, status: StatusCode, code: &str, message: &str) -> Response {
    native_json(status, json!({"error":format!("{code}: {message}")}), headers)
}

fn thread_json(thread: &Value) -> Value {
    let mut thread = thread.clone();
    if let Some(object) = thread.as_object_mut() {
        if !object.get("metadata").is_some_and(Value::is_object) {
            object.remove("metadata");
        }
    }
    thread
}

fn branch_meta(metadata: &Value) -> Option<Value> {
    let object = metadata.as_object()?;
    let parent = object.get("parentThreadId")?.as_str()?;
    let point = object.get("branchPointMessageId")?.as_str()?;
    let created = object.get("branchPointCreatedAt")?.as_str()?;
    let branch_created = object.get("branchCreatedAt")?.as_str()?;
    Some(json!({
        "parentThreadId": parent,
        "branchPointMessageId": point,
        "branchPointCreatedAt": created,
        "branchCreatedAt": branch_created
    }))
}

fn branch_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        return vec![issue("root", "Invalid input: expected object")];
    }
    let mut issues = Vec::new();
    match body.get("branchPointMessageId") {
        Some(Value::String(value)) if !value.is_empty() => {}
        Some(Value::String(_)) => issues.push(issue("branchPointMessageId", "String must contain at least 1 character(s)")),
        _ => issues.push(issue("branchPointMessageId", "Invalid input: expected string")),
    }
    if let Some(metadata) = body.get("metadata") {
        if let Some(object) = metadata.as_object() {
            for key in BRANCH_KEYS {
                if object.contains_key(key) {
                    issues.push(issue(&format!("metadata.{key}"), "Reserved branch metadata key"));
                }
            }
        } else {
            issues.push(issue("metadata", "Invalid input: expected record"));
        }
    }
    if let Some(title) = body.get("title") {
        if !title.is_string() {
            issues.push(issue("title", "Invalid input: expected string"));
        }
    }
    issues.extend(unexpected_keys(body, &["branchPointMessageId", "title", "metadata"]));
    issues
}

pub(super) async fn branch_thread(
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let issues = branch_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let point_id = json_string(body, "branchPointMessageId").unwrap_or_default();
    let title = json_string(body, "title").unwrap_or("");
    let metadata = body.get("metadata").cloned().unwrap_or_else(|| json!({}));
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return storage_failure(headers),
    };
    let source = match sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) FROM scarlett_threads WHERE id=$1 FOR UPDATE"#,
    )
    .bind(thread_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(thread)) => thread,
        Ok(None) => return branch_error(headers, StatusCode::NOT_FOUND, "BRANCH_NOT_FOUND", "Thread not found"),
        Err(_) => return storage_failure(headers),
    };
    let resource_id = source["resourceId"].as_str().unwrap_or_default().to_owned();
    let point = match sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('id',id,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) FROM scarlett_messages WHERE id=$1 AND thread_id=$2"#,
    )
    .bind(&point_id)
    .bind(thread_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(point)) => point,
        Ok(None) => return branch_error(headers, StatusCode::NOT_FOUND, "BRANCH_NOT_FOUND", "Branch point message not found"),
        Err(_) => return storage_failure(headers),
    };
    let point_created = point["createdAt"].as_str().unwrap_or_default().to_owned();
    let mut child_id = String::new();
    let mut inserted = false;
    for attempt in 0..5 {
        child_id = format!("branch-{}-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()), attempt);
        let mut meta = metadata.clone();
        if let Value::Object(object) = &mut meta {
            object.insert("parentThreadId".to_owned(), json!(thread_id));
            object.insert("branchPointMessageId".to_owned(), json!(point_id));
            object.insert("branchPointCreatedAt".to_owned(), json!(point_created));
            object.insert("branchCreatedAt".to_owned(), json!(chrono::Utc::now().to_rfc3339()));
        }
        let result = sqlx::query_scalar::<_, Value>(
            r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ") VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW()) RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#,
        )
        .bind(&child_id)
        .bind(&resource_id)
        .bind(title)
        .bind(&meta)
        .fetch_optional(&mut *tx)
        .await;
        match result {
            Ok(Some(thread)) => {
                let branch = branch_meta(&thread["metadata"]).unwrap_or_else(|| json!({"parentThreadId":thread_id,"branchPointMessageId":point_id,"branchPointCreatedAt":point_created,"branchCreatedAt":chrono::Utc::now().to_rfc3339()}));
                let copy = sqlx::query(
                    r#"INSERT INTO scarlett_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId") SELECT 'branch-' || gen_random_uuid()::text,$1,content,role,type,"createdAt","createdAtZ",$2 FROM scarlett_messages WHERE thread_id=$3 AND "resourceId"=$2 AND COALESCE("createdAtZ", "createdAt") <= COALESCE($4::timestamptz,NOW()) AT TIME ZONE 'UTC'"#,
                )
                .bind(&child_id)
                .bind(&resource_id)
                .bind(thread_id)
                .bind(&point_created)
                .execute(&mut *tx)
                .await;
                if copy.is_err() {
                    return storage_failure(headers);
                }
                if tx.commit().await.is_err() {
                    return storage_failure(headers);
                }
                return native_json(StatusCode::OK, json!({"thread":thread_json(&thread),"branch":branch}), headers);
            }
            Ok(None) => return storage_failure(headers),
            Err(_) => {
                if attempt == 4 {
                    return branch_error(headers, StatusCode::CONFLICT, "BRANCH_MUTATION_CONFLICT", "Could not generate a unique branch thread id.");
                }
            }
        }
        inserted = true;
    }
    let _ = inserted;
    branch_error(headers, StatusCode::CONFLICT, "BRANCH_MUTATION_CONFLICT", "Could not generate a unique branch thread id.")
}

pub(super) async fn parent_thread(pool: &PgPool, thread_id: &str, headers: &axum::http::HeaderMap) -> Response {
    let thread = match read_thread_by_id(pool, thread_id).await {
        Ok(Some(thread)) => thread,
        Ok(None) => return branch_error(headers, StatusCode::NOT_FOUND, "BRANCH_NOT_FOUND", "Thread not found"),
        Err(_) => return storage_failure(headers),
    };
    let Some(parent_id) = thread["metadata"]["parentThreadId"].as_str() else {
        return native_json(StatusCode::OK, Value::Null, headers);
    };
    match read_thread_by_id(pool, parent_id).await {
        Ok(Some(parent)) => native_json(StatusCode::OK, thread_json(&parent), headers),
        Ok(None) => branch_error(headers, StatusCode::NOT_FOUND, "BRANCH_NOT_FOUND", "Parent thread not found"),
        Err(_) => storage_failure(headers),
    }
}

pub(super) async fn list_branches(pool: &PgPool, thread_id: &str, page: i64, per_page: i64, headers: &axum::http::HeaderMap) -> Response {
    let total = match sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM scarlett_threads WHERE metadata->>'parentThreadId'=$1"#).bind(thread_id).fetch_one(pool).await {
        Ok(total) => total,
        Err(_) => return storage_failure(headers),
    };
    let offset = page.saturating_mul(per_page);
    let rows = match sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('thread',jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')),'branch',jsonb_build_object('parentThreadId',metadata->>'parentThreadId','branchPointMessageId',metadata->>'branchPointMessageId','branchPointCreatedAt',metadata->>'branchPointCreatedAt','branchCreatedAt',metadata->>'branchCreatedAt')) FROM scarlett_threads WHERE metadata->>'parentThreadId'=$1 ORDER BY "createdAtZ" ASC, id ASC LIMIT $2 OFFSET $3"#,
    )
    .bind(thread_id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return storage_failure(headers),
    };
    native_json(StatusCode::OK, json!({"branches":rows,"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(rows.len() as i64) < total}), headers)
}

pub(super) async fn branch_history(pool: &PgPool, thread_id: &str, headers: &axum::http::HeaderMap) -> Response {
    let mut chain = Vec::new();
    let mut current = thread_id.to_owned();
    for _ in 0..1000 {
        let thread = match read_thread_by_id(pool, &current).await {
            Ok(Some(thread)) => thread,
            Ok(None) => return branch_error(headers, StatusCode::NOT_FOUND, "BRANCH_NOT_FOUND", "Thread not found"),
            Err(_) => return storage_failure(headers),
        };
        let parent = thread["metadata"]["parentThreadId"].as_str().map(str::to_owned);
        chain.push((thread.clone(), parent.clone()));
        match parent {
            Some(parent) => current = parent,
            None => break,
        }
    }
    chain.reverse();
    let history: Vec<Value> = chain.into_iter().map(|(thread, parent)| {
        let branch = if parent.is_some() { branch_meta(&thread["metadata"]) } else { None };
        json!({"thread":thread_json(&thread),"branch":branch})
    }).collect();
    native_json(StatusCode::OK, json!({"history":history}), headers)
}
