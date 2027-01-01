use std::collections::HashSet;

use super::*;
use scarlett_runtime::pg::memory_api;

const BRANCH_KEY: &str = "__mastra_thread_branch";
const PARENT_KEY: &str = "__mastra_thread_branch_parent";
const STATE_KEY: &str = "__mastra_thread_branch_state";
const RESERVED_KEYS: [&str; 4] = [BRANCH_KEY, PARENT_KEY, STATE_KEY, "memoryTokenLimiter"];
const MAX_DEPTH: usize = 100;

#[derive(Debug)]
pub(super) struct BranchError {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

impl BranchError {
    fn not_found() -> Self {
        Self { status: StatusCode::NOT_FOUND, code: "BRANCH_NOT_FOUND", message: "The requested thread branch is unavailable." }
    }

    fn corrupt(message: &'static str) -> Self {
        Self { status: StatusCode::UNPROCESSABLE_ENTITY, code: "BRANCH_LINEAGE_CORRUPT", message }
    }

    fn conflict(message: &'static str) -> Self {
        Self { status: StatusCode::CONFLICT, code: "BRANCH_MUTATION_CONFLICT", message }
    }

    fn response(self, headers: &axum::http::HeaderMap) -> Response {
        native_json(self.status, json!({"error":format!("{}: {}",self.code,self.message)}), headers)
    }
}

#[derive(Clone, Debug)]
struct Branch {
    parent: String,
    point: String,
    point_created: chrono::DateTime<chrono::Utc>,
    created: chrono::DateTime<chrono::Utc>,
    observational_memory_thread: String,
    state: String,
}

#[derive(Clone, Debug)]
struct Entry {
    thread: Value,
    branch: Option<Branch>,
}

fn timestamp(value: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    value.as_str().and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok()).map(|date| date.with_timezone(&chrono::Utc))
}

fn message_time(message: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    timestamp(&message["createdAt"])
}

fn compare_messages(left: &Value, right: &Value) -> std::cmp::Ordering {
    message_time(left).cmp(&message_time(right)).then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
}

fn parse_branch(thread: &Value) -> Result<Option<Branch>, BranchError> {
    let metadata = thread["metadata"].as_object();
    let raw = metadata.and_then(|metadata| metadata.get(BRANCH_KEY));
    let parent = metadata.and_then(|metadata| metadata.get(PARENT_KEY));
    let state = metadata.and_then(|metadata| metadata.get(STATE_KEY));
    let Some(raw) = raw else {
        return if parent.is_some() || state.is_some() {
            Err(BranchError::corrupt("Stored branch lineage is invalid."))
        } else {
            Ok(None)
        };
    };
    let Some(raw) = raw.as_object() else {
        return Err(BranchError::corrupt("Stored branch lineage is invalid."));
    };
    if raw.keys().any(|key| !["parentThreadId", "branchPointMessageId", "branchPointCreatedAt", "branchCreatedAt", "observationalMemoryThreadId", "state"].contains(&key.as_str())) {
        return Err(BranchError::corrupt("Stored branch lineage is invalid."));
    }
    let string = |key| raw.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
    let (Some(parent_id), Some(point), Some(observational), Some(branch_state)) = (
        string("parentThreadId"),
        string("branchPointMessageId"),
        string("observationalMemoryThreadId"),
        string("state"),
    ) else {
        return Err(BranchError::corrupt("Stored branch lineage is invalid."));
    };
    if !matches!(branch_state, "pending" | "ready")
        || parent.and_then(Value::as_str) != Some(parent_id)
        || state.and_then(Value::as_str) != Some(branch_state)
        || observational != thread["id"].as_str().unwrap_or_default()
    {
        return Err(BranchError::corrupt("Stored branch lineage is invalid."));
    }
    let (Some(point_created), Some(created)) = (timestamp(&raw["branchPointCreatedAt"]), timestamp(&raw["branchCreatedAt"])) else {
        return Err(BranchError::corrupt("Stored branch lineage is invalid."));
    };
    Ok(Some(Branch {
        parent: parent_id.to_owned(),
        point: point.to_owned(),
        point_created,
        created,
        observational_memory_thread: observational.to_owned(),
        state: branch_state.to_owned(),
    }))
}

fn public_branch(branch: &Branch) -> Value {
    json!({
        "parentThreadId":branch.parent,
        "branchPointMessageId":branch.point,
        "branchPointCreatedAt":branch.point_created.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
        "branchCreatedAt":branch.created.to_rfc3339_opts(chrono::SecondsFormat::Millis,true)
    })
}

fn public_thread(entry: &Entry) -> Value {
    let mut thread = entry.thread.clone();
    sanitize_thread(&mut thread);
    thread
}

async fn lineage(pool: &PgPool, scope: &MemoryScope, thread_id: &str) -> Result<Vec<Entry>, BranchError> {
    let mut entries = Vec::new();
    let mut visited = HashSet::new();
    let mut current = thread_id.to_owned();
    let mut resource = None;
    loop {
        if !visited.insert(current.clone()) {
            return Err(BranchError::corrupt("Stored thread branch lineage contains a cycle."));
        }
        if entries.len() > MAX_DEPTH {
            return Err(BranchError { status: StatusCode::BAD_REQUEST, code: "BRANCH_INVALID_REQUEST", message: "Thread branch ancestry exceeds the maximum depth of 100." });
        }
        let thread = memory_api::get_thread(pool, scope, &current)
            .await
            .map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?
            .ok_or_else(BranchError::not_found)?;
        let branch = parse_branch(&thread)?;
        if branch.as_ref().is_some_and(|branch| branch.state == "pending") {
            return Err(BranchError::not_found());
        }
        let thread_resource = thread["resourceId"].as_str().unwrap_or_default();
        if resource.get_or_insert_with(|| thread_resource.to_owned()) != thread_resource {
            return Err(BranchError::corrupt("Stored thread branch lineage crosses resources."));
        }
        current = branch.as_ref().map_or_else(String::new, |branch| branch.parent.clone());
        entries.push(Entry { thread, branch });
        if current.is_empty() {
            break;
        }
    }
    entries.reverse();
    Ok(entries)
}

async fn reachable_messages_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Vec<Value>, BranchError> {
    let entries = lineage_tx(tx, scope, thread_id).await?;
    collect_reachable(tx, scope, &entries).await
}

async fn lineage_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Vec<Entry>, BranchError> {
    let mut entries = Vec::new();
    let mut visited = HashSet::new();
    let mut current = thread_id.to_owned();
    let mut resource = None;
    loop {
        if !visited.insert(current.clone()) {
            return Err(BranchError::corrupt("Stored thread branch lineage contains a cycle."));
        }
        if entries.len() > MAX_DEPTH {
            return Err(BranchError { status: StatusCode::BAD_REQUEST, code: "BRANCH_INVALID_REQUEST", message: "Thread branch ancestry exceeds the maximum depth of 100." });
        }
        let thread = memory_api::get_thread_tx(tx, scope, &current)
            .await
            .map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?
            .ok_or_else(BranchError::not_found)?;
        let branch = parse_branch(&thread)?;
        if branch.as_ref().is_some_and(|branch| branch.state == "pending") {
            return Err(BranchError::not_found());
        }
        let thread_resource = thread["resourceId"].as_str().unwrap_or_default();
        if resource.get_or_insert_with(|| thread_resource.to_owned()) != thread_resource {
            return Err(BranchError::corrupt("Stored thread branch lineage crosses resources."));
        }
        current = branch.as_ref().map_or_else(String::new, |branch| branch.parent.clone());
        entries.push(Entry { thread, branch });
        if current.is_empty() {
            break;
        }
    }
    entries.reverse();
    Ok(entries)
}

async fn collect_reachable(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    entries: &[Entry],
) -> Result<Vec<Value>, BranchError> {
    let mut reachable = Vec::new();
    for entry in entries {
        let resource = entry.thread["resourceId"].as_str().unwrap_or_default();
        let mut physical = memory_api::physical_messages_tx(tx, scope, entry.thread["id"].as_str().unwrap_or_default(), resource)
            .await
            .map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?;
        physical.sort_by(compare_messages);
        let Some(branch) = &entry.branch else {
            reachable = physical;
            continue;
        };
        let point = reachable.iter().find(|message| message["id"] == branch.point).cloned().ok_or_else(|| BranchError::corrupt("Stored thread branch point is not reachable."))?;
        if message_time(&point) != Some(branch.point_created) || point["resourceId"] != entry.thread["resourceId"] {
            return Err(BranchError::corrupt("Stored thread branch point is not reachable."));
        }
        if physical.iter().any(|message| compare_messages(message, &point) != std::cmp::Ordering::Greater) {
            return Err(BranchError::corrupt("Stored thread branch contains a message outside its branch segment."));
        }
        reachable.retain(|message| compare_messages(message, &point) != std::cmp::Ordering::Greater);
        reachable.extend(physical);
        reachable.sort_by(compare_messages);
        reachable.dedup_by(|left, right| left["id"] == right["id"]);
    }
    Ok(reachable)
}

pub(super) async fn reachable_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Vec<Value>, BranchError> {
    let entries = lineage(pool, scope, thread_id).await?;
    let mut reachable = Vec::new();
    for entry in &entries {
        let resource = entry.thread["resourceId"].as_str().unwrap_or_default();
        let mut physical = memory_api::physical_messages(pool, scope, entry.thread["id"].as_str().unwrap_or_default(), resource)
            .await
            .map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?;
        physical.sort_by(compare_messages);
        let Some(branch) = &entry.branch else {
            reachable = physical;
            continue;
        };
        let point = reachable.iter().find(|message| message["id"] == branch.point).cloned().ok_or_else(|| BranchError::corrupt("Stored thread branch point is not reachable."))?;
        if message_time(&point) != Some(branch.point_created) || point["resourceId"] != entry.thread["resourceId"] {
            return Err(BranchError::corrupt("Stored thread branch point is not reachable."));
        }
        if physical.iter().any(|message| compare_messages(message, &point) != std::cmp::Ordering::Greater) {
            return Err(BranchError::corrupt("Stored thread branch contains a message outside its branch segment."));
        }
        reachable.retain(|message| compare_messages(message, &point) != std::cmp::Ordering::Greater);
        reachable.extend(physical);
        reachable.sort_by(compare_messages);
        reachable.dedup_by(|left, right| left["id"] == right["id"]);
    }
    Ok(reachable)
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
            for key in object.keys().filter(|key| RESERVED_KEYS.contains(&key.as_str()) || key.as_str() == "workingMemory") {
                issues.push(issue(&format!("metadata.{key}"), "Reserved branch metadata key"));
            }
        } else {
            issues.push(issue("metadata", "Invalid input: expected record"));
        }
    }
    if body.get("title").is_some_and(|title| !title.is_string()) {
        issues.push(issue("title", "Invalid input: expected string"));
    }
    issues.extend(unexpected_keys(body, &["branchPointMessageId", "title", "metadata"]));
    issues
}

pub(super) async fn branch_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    body: &Value,
    headers: &axum::http::HeaderMap,
) -> Response {
    let issues = branch_body_issues(body);
    if !issues.is_empty() {
        return invalid_request_body(headers, issues);
    }
    let result: Result<Value, BranchError> = async {
        let initial = reachable_messages(pool, scope, thread_id).await?;
        let point_id = json_string(body, "branchPointMessageId").unwrap_or_default();
        let point = initial.iter().find(|message| message["id"] == point_id).cloned().ok_or_else(BranchError::not_found)?;
        let entries = lineage(pool, scope, thread_id).await?;
        let source = entries.last().ok_or_else(BranchError::not_found)?;
        let resource = source.thread["resourceId"].as_str().unwrap_or_default().to_owned();
        let mut tx = pool.begin().await.map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?;
        let locked = sqlx::query_scalar::<_, Value>(&format!(
            r#"SELECT {} FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#,
            memory_api::THREAD_JSON,
        ))
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?
        .ok_or_else(BranchError::not_found)?;
        if locked["updatedAt"] != source.thread["updatedAt"] || locked["metadata"] != source.thread["metadata"] {
            return Err(BranchError::conflict("The source thread changed while the branch was being created."));
        }
        let current = reachable_messages_tx(&mut tx, scope, thread_id).await?;
        if current != initial {
            return Err(BranchError::conflict("The source thread changed while the branch was being created."));
        }
        for attempt in 0..5 {
            let child_id = uuid::Uuid::new_v4().to_string();
            let created = chrono::Utc::now();
            let branch = Branch {
                parent: thread_id.to_owned(),
                point: point_id.to_owned(),
                point_created: message_time(&point).ok_or_else(BranchError::not_found)?,
                created,
                observational_memory_thread: child_id.clone(),
                state: "ready".to_owned(),
            };
            let mut metadata = body.get("metadata").cloned().unwrap_or_else(|| json!({}));
            let object = metadata.as_object_mut().ok_or_else(|| BranchError::conflict("Invalid branch metadata."))?;
            object.insert(BRANCH_KEY.to_owned(), json!({
                "parentThreadId":branch.parent,
                "branchPointMessageId":branch.point,
                "branchPointCreatedAt":branch.point_created.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
                "branchCreatedAt":branch.created.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
                "observationalMemoryThreadId":branch.observational_memory_thread,
                "state":branch.state
            }));
            object.insert(PARENT_KEY.to_owned(), json!(thread_id));
            object.insert(STATE_KEY.to_owned(), json!("ready"));
            let title = json_string(body, "title").unwrap_or_else(|| source.thread["title"].as_str().unwrap_or_default());
            let inserted = sqlx::query_scalar::<_, Value>(&format!(
                r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
                VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW(),$5,$6)
                RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char("createdAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char("updatedAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#
            ))
            .bind(&child_id)
            .bind(&resource)
            .bind(title)
            .bind(&metadata)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(&mut *tx)
            .await;
            match inserted {
                Ok(Some(thread)) => {
                    tx.commit().await.map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?;
                    let entry = Entry { thread: thread.clone(), branch: Some(branch.clone()) };
                    return Ok(json!({"thread":public_thread(&entry),"branch":public_branch(&branch)}));
                }
                Ok(None) => return Err(BranchError::conflict("Unable to allocate a unique branch thread ID")),
                Err(error) if attempt < 4 && error.as_database_error().is_some_and(|error| error.code().as_deref() == Some("23505")) => continue,
                Err(_) => return Err(BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" }),
            }
        }
        Err(BranchError::conflict("Could not generate a unique branch thread id."))
    }
    .await;
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(error) => error.response(headers),
    }
}

pub(super) async fn parent_thread(pool: &PgPool, scope: &MemoryScope, thread_id: &str, headers: &axum::http::HeaderMap) -> Response {
    match lineage(pool, scope, thread_id).await {
        Ok(entries) if entries.len() > 1 => native_json(StatusCode::OK, public_thread(&entries[entries.len() - 2]), headers),
        Ok(_) => native_json(StatusCode::OK, Value::Null, headers),
        Err(error) => error.response(headers),
    }
}

pub(super) async fn branch_history(pool: &PgPool, scope: &MemoryScope, thread_id: &str, headers: &axum::http::HeaderMap) -> Response {
    match lineage(pool, scope, thread_id).await {
        Ok(entries) => {
            let history = entries.iter().map(|entry| json!({"thread":public_thread(entry),"branch":entry.branch.as_ref().map(public_branch)})).collect::<Vec<_>>();
            native_json(StatusCode::OK, json!({"history":history}), headers)
        }
        Err(error) => error.response(headers),
    }
}

pub(super) async fn list_branches(pool: &PgPool, scope: &MemoryScope, thread_id: &str, page: i64, per_page: Option<i64>, headers: &axum::http::HeaderMap) -> Response {
    let result: Result<Value, BranchError> = async {
        let entries = lineage(pool, scope, thread_id).await?;
        let parent = entries.last().ok_or_else(BranchError::not_found)?;
        let resource = parent.thread["resourceId"].as_str().unwrap_or_default();
        let rows = sqlx::query_scalar::<_, Value>(&format!(
            r#"SELECT jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ","createdAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ","updatedAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')) FROM scarlett_threads WHERE org_id=$1 AND project_id=$2 AND "resourceId"=$3 AND metadata->>'__mastra_thread_branch_parent'=$4 AND metadata->>'__mastra_thread_branch_state'='ready' ORDER BY COALESCE("createdAtZ","createdAt"),id"#
        ))
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(resource)
        .bind(thread_id)
        .fetch_all(pool)
        .await
        .map_err(|_| BranchError { status: StatusCode::INTERNAL_SERVER_ERROR, code: "INTERNAL_ERROR", message: "Internal Server Error" })?;
        let mut branches = Vec::new();
        for thread in rows {
            let branch = parse_branch(&thread)?;
            let Some(branch) = branch else { continue };
            lineage(pool, scope, thread["id"].as_str().unwrap_or_default()).await?;
            let entry = Entry { thread, branch: Some(branch.clone()) };
            branches.push(json!({"thread":public_thread(&entry),"branch":public_branch(&branch)}));
        }
        let total = branches.len();
        let branches = per_page.map_or(branches.clone(), |per_page| {
            branches.into_iter().skip(page.saturating_mul(per_page).max(0) as usize).take(per_page.max(0) as usize).collect()
        });
        Ok(json!({"branches":branches,"total":total,"page":page,"perPage":per_page.map_or(json!(false),|value|json!(value)),"hasMore":per_page.is_some_and(|per_page|page.saturating_add(1).saturating_mul(per_page)<total as i64)}))
    }
    .await;
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(error) => error.response(headers),
    }
}
