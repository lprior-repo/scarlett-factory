use std::collections::HashSet;

use super::*;
use scarlett_runtime::pg::memory_api;

/// Branch lineage lives in the 0200 columns, never in metadata JSON. Migration
/// 0201 backfills only rows written by the old metadata-based implementation.
const MAX_DEPTH: usize = 100;

#[derive(Debug)]
pub(super) struct BranchError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl BranchError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn missing_thread() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "BRANCH_NOT_FOUND",
            "Thread branch was not found or is not accessible.",
        )
    }

    fn point_not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "BRANCH_NOT_FOUND",
            "The requested thread branch is unavailable.",
        )
    }

    fn corrupt(message: &'static str) -> Self {
        Self::new(StatusCode::CONFLICT, "BRANCH_LINEAGE_CORRUPT", message)
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "BRANCH_MUTATION_CONFLICT", message)
    }

    fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Internal Server Error",
        )
    }

    fn response(self, headers: &axum::http::HeaderMap) -> Response {
        native_json(
            self.status,
            json!({"error":{"code":self.code,"message":self.message}}),
            headers,
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct Branch {
    parent: String,
    point: String,
    point_created: chrono::DateTime<chrono::Utc>,
    created: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Debug)]
struct Entry {
    thread: Value,
    branch: Option<Branch>,
}

fn message_time(message: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    message["createdAt"]
        .as_str()
        .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
        .map(|date| date.with_timezone(&chrono::Utc))
}

fn compare_messages(left: &Value, right: &Value) -> std::cmp::Ordering {
    message_time(left)
        .cmp(&message_time(right))
        .then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
}

/// Column projection paired with `memory_api::THREAD_JSON`. `THREAD_JSON`
/// intentionally does not expose branch state; branch routes read it here.
const BRANCH_COLUMNS: &str =
    r#""parentThreadId","branchPointMessageId","branchPointCreatedAt","branchCreatedAt""#;

fn parse_branch(
    parent: Option<String>,
    point: Option<String>,
    point_created: Option<chrono::DateTime<chrono::Utc>>,
    created: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<Option<Branch>, BranchError> {
    match (parent, point, point_created, created) {
        (None, None, None, None) => Ok(None),
        (Some(parent), Some(point), Some(point_created), Some(created))
            if !parent.is_empty() && !point.is_empty() =>
        {
            Ok(Some(Branch {
                parent,
                point,
                point_created,
                created,
            }))
        }
        _ => Err(BranchError::corrupt("Stored branch lineage is invalid.")),
    }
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

type BranchRow = (
    Value,
    Option<String>,
    Option<String>,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
);

fn entry_from_row(row: BranchRow) -> Result<Entry, BranchError> {
    let (thread, parent, point, point_created, created) = row;
    let branch = parse_branch(parent, point, point_created, created)?;
    Ok(Entry { thread, branch })
}

async fn read_entry(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Entry, BranchError> {
    let row = sqlx::query_as::<_, BranchRow>(&format!(
        r#"SELECT {},{} FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3"#,
        memory_api::THREAD_JSON,
        BRANCH_COLUMNS,
    ))
    .bind(thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(pool)
    .await
    .map_err(|_| BranchError::internal())?
    .ok_or_else(BranchError::missing_thread)?;
    entry_from_row(row)
}

async fn read_entry_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Entry, BranchError> {
    let row = sqlx::query_as::<_, BranchRow>(&format!(
        r#"SELECT {},{} FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3"#,
        memory_api::THREAD_JSON,
        BRANCH_COLUMNS,
    ))
    .bind(thread_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| BranchError::internal())?
    .ok_or_else(BranchError::missing_thread)?;
    entry_from_row(row)
}

async fn lineage(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Vec<Entry>, BranchError> {
    let mut current = read_entry(pool, scope, thread_id).await?;
    let mut entries = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut resource: Option<String> = None;
    loop {
        let id = current.thread["id"].as_str().unwrap_or_default().to_owned();
        if !visited.insert(id) {
            return Err(BranchError::corrupt(
                "Stored thread branch lineage contains a cycle.",
            ));
        }
        if entries.len() > MAX_DEPTH {
            return Err(BranchError::new(
                StatusCode::BAD_REQUEST,
                "BRANCH_INVALID_REQUEST",
                "Thread branch ancestry exceeds the maximum depth of 100.",
            ));
        }
        let thread_resource = current.thread["resourceId"].as_str().unwrap_or_default();
        if resource.get_or_insert_with(|| thread_resource.to_owned()) != thread_resource {
            return Err(BranchError::corrupt(
                "Stored thread branch lineage crosses resources.",
            ));
        }
        let parent = current.branch.as_ref().map(|branch| branch.parent.clone());
        entries.push(current);
        match parent {
            Some(parent) => current = read_entry(pool, scope, &parent).await?,
            None => break,
        }
    }
    entries.reverse();
    Ok(entries)
}

async fn lineage_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Vec<Entry>, BranchError> {
    let mut current = read_entry_tx(tx, scope, thread_id).await?;
    let mut entries = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut resource: Option<String> = None;
    loop {
        let id = current.thread["id"].as_str().unwrap_or_default().to_owned();
        if !visited.insert(id) {
            return Err(BranchError::corrupt(
                "Stored thread branch lineage contains a cycle.",
            ));
        }
        if entries.len() > MAX_DEPTH {
            return Err(BranchError::new(
                StatusCode::BAD_REQUEST,
                "BRANCH_INVALID_REQUEST",
                "Thread branch ancestry exceeds the maximum depth of 100.",
            ));
        }
        let thread_resource = current.thread["resourceId"].as_str().unwrap_or_default();
        if resource.get_or_insert_with(|| thread_resource.to_owned()) != thread_resource {
            return Err(BranchError::corrupt(
                "Stored thread branch lineage crosses resources.",
            ));
        }
        let parent = current.branch.as_ref().map(|branch| branch.parent.clone());
        entries.push(current);
        match parent {
            Some(parent) => current = read_entry_tx(tx, scope, &parent).await?,
            None => break,
        }
    }
    entries.reverse();
    Ok(entries)
}

fn merge_segment(
    reachable: &mut Vec<Value>,
    physical: &mut Vec<Value>,
    entry: &Entry,
) -> Result<(), BranchError> {
    physical.sort_by(compare_messages);
    let Some(branch) = &entry.branch else {
        *reachable = std::mem::take(physical);
        return Ok(());
    };
    let point = reachable
        .iter()
        .find(|message| message["id"] == branch.point)
        .cloned()
        .ok_or_else(|| BranchError::corrupt("Stored thread branch point is not reachable."))?;
    if message_time(&point) != Some(branch.point_created)
        || point["resourceId"] != entry.thread["resourceId"]
    {
        return Err(BranchError::corrupt(
            "Stored thread branch point is not reachable.",
        ));
    }
    if physical
        .iter()
        .any(|message| compare_messages(message, &point) != std::cmp::Ordering::Greater)
    {
        return Err(BranchError::corrupt(
            "Stored thread branch contains a message outside its branch segment.",
        ));
    }
    reachable.retain(|message| compare_messages(message, &point) != std::cmp::Ordering::Greater);
    reachable.append(physical);
    reachable.sort_by(compare_messages);
    reachable.dedup_by(|left, right| left["id"] == right["id"]);
    Ok(())
}

async fn collect_reachable(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    entries: &[Entry],
) -> Result<Vec<Value>, BranchError> {
    let mut reachable = Vec::new();
    for entry in entries {
        let resource = entry.thread["resourceId"].as_str().unwrap_or_default();
        let mut physical = memory_api::physical_messages_tx(
            tx,
            scope,
            entry.thread["id"].as_str().unwrap_or_default(),
            resource,
        )
        .await
        .map_err(|_| BranchError::internal())?;
        merge_segment(&mut reachable, &mut physical, entry)?;
    }
    Ok(reachable)
}

pub(super) async fn reachable_messages_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Vec<Value>, BranchError> {
    let entries = lineage_tx(tx, scope, thread_id).await?;
    collect_reachable(tx, scope, &entries).await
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
        let mut physical = memory_api::physical_messages(
            pool,
            scope,
            entry.thread["id"].as_str().unwrap_or_default(),
            resource,
        )
        .await
        .map_err(|_| BranchError::internal())?;
        merge_segment(&mut reachable, &mut physical, entry)?;
    }
    Ok(reachable)
}

const BRANCH_SCHEMA_RESERVED_KEYS: &[&str] = &[
    "__scarlett_thread_branch",
    "__scarlett_thread_branch_parent",
    "__scarlett_thread_branch_state",
    "workingMemory",
];

fn branch_body_issues(body: &Value) -> Vec<Value> {
    if !body.is_object() {
        return vec![issue("root", "Invalid input: expected object")];
    }
    let mut issues = Vec::new();
    match body.get("branchPointMessageId") {
        Some(Value::String(value)) if !value.is_empty() => {}
        Some(Value::String(_)) => issues.push(issue(
            "branchPointMessageId",
            "String must contain at least 1 character(s)",
        )),
        _ => issues.push(issue(
            "branchPointMessageId",
            "Invalid input: expected string",
        )),
    }
    if let Some(metadata) = body.get("metadata") {
        if !metadata.is_object() {
            issues.push(issue("metadata", "Invalid input: expected record"));
        } else if let Some(metadata) = metadata.as_object() {
            for key in metadata.keys() {
                if BRANCH_SCHEMA_RESERVED_KEYS.contains(&key.as_str()) {
                    issues.push(issue(
                        &format!("metadata.{key}"),
                        &format!(
                            "Thread metadata key \"{key}\" cannot be set when creating a branch."
                        ),
                    ));
                }
            }
        }
    }
    if body.get("title").is_some_and(|title| !title.is_string()) {
        issues.push(issue("title", "Invalid input: expected string"));
    }
    issues.extend(unexpected_keys(
        body,
        &["branchPointMessageId", "title", "metadata"],
    ));
    issues
}

fn branch_metadata(body: &Value) -> Result<Value, BranchError> {
    if let Some(key) = body
        .get("metadata")
        .and_then(|value| reserved_metadata_key(value, None))
    {
        return Err(BranchError::conflict(format!(
            "Thread metadata key \"{key}\" is reserved for Scarlett-managed memory state."
        )));
    }
    prepared_metadata(body.get("metadata"), None)
        .map(|metadata| metadata.unwrap_or_else(|| json!({})))
        .map_err(|key| {
            BranchError::conflict(format!(
                "Thread metadata key \"{key}\" is reserved for Scarlett-managed memory state."
            ))
        })
}

pub(super) async fn insert_branch(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
    point: &Value,
    point_created: chrono::DateTime<chrono::Utc>,
    resource: &str,
    title: &str,
    metadata: &Value,
    mut ids: impl Iterator<Item = String>,
) -> Result<(Value, Branch), BranchError> {
    for _ in 0..5 {
        let Some(child_id) = ids.next() else {
            return Err(BranchError::conflict(
                "Could not generate a unique branch thread id.",
            ));
        };
        let created = chrono::Utc::now();
        let branch = Branch {
            parent: thread_id.to_owned(),
            point: point["id"].as_str().unwrap_or_default().to_owned(),
            point_created,
            created,
        };
        let mut savepoint = sqlx::Acquire::begin(&mut *tx)
            .await
            .map_err(|_| BranchError::internal())?;
        let inserted = sqlx::query_scalar::<_, Value>(&format!(
            r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id,"parentThreadId","branchPointMessageId","branchPointCreatedAt","branchCreatedAt")
                VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW(),$5,$6,$7,$8,$9,$10)
                RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char("createdAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char("updatedAtZ" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#
        ))
        .bind(&child_id)
        .bind(resource)
        .bind(title)
        .bind(metadata)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(&branch.parent)
        .bind(&branch.point)
        .bind(branch.point_created)
        .bind(branch.created)
        .fetch_optional(&mut *savepoint)
        .await;
        match inserted {
            Ok(Some(thread)) => {
                savepoint
                    .commit()
                    .await
                    .map_err(|_| BranchError::internal())?;
                tx.commit().await.map_err(|_| BranchError::internal())?;
                return Ok((thread, branch));
            }
            Ok(None) => {
                savepoint
                    .rollback()
                    .await
                    .map_err(|_| BranchError::internal())?;
                return Err(BranchError::conflict(
                    "Unable to allocate a unique branch thread ID",
                ));
            }
            Err(error)
                if error
                    .as_database_error()
                    .is_some_and(|error| error.code().as_deref() == Some("23505")) =>
            {
                savepoint
                    .rollback()
                    .await
                    .map_err(|_| BranchError::internal())?;
                continue;
            }
            Err(_) => return Err(BranchError::internal()),
        }
    }
    Err(BranchError::conflict(
        "Could not generate a unique branch thread id.",
    ))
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
        // The source row is locked before the first read and every read of
        // the source lineage happens inside this one transaction. A concurrent
        // branch therefore serializes on the source row lock and observes the
        // first branch's committed messages instead of branching off a stale
        // snapshot (the previous implementation read reachable messages
        // before taking the lock, so two concurrent branches could both
        // succeed from the same stale history).
        let mut tx = pool.begin().await.map_err(|_| BranchError::internal())?;
        sqlx::query_scalar::<_, String>(
            r#"SELECT id FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3 FOR UPDATE"#,
        )
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| BranchError::internal())?
        .ok_or_else(BranchError::missing_thread)?;
        let entries = lineage_tx(&mut tx, scope, thread_id).await?;
        let source = entries.last().ok_or_else(BranchError::missing_thread)?;
        let resource = source.thread["resourceId"].as_str().unwrap_or_default().to_owned();
        let current = collect_reachable(&mut tx, scope, &entries).await?;
        let point_id = json_string(body, "branchPointMessageId").unwrap_or_default();
        let point = current
            .iter()
            .find(|message| message["id"] == point_id)
            .cloned()
            .ok_or_else(BranchError::point_not_found)?;
        let mut metadata = branch_metadata(body)?;
        if let Some(working_memory) = source.thread["metadata"].get("workingMemory")
            && working_memory.is_string()
            && let Some(object) = metadata.as_object_mut()
        {
            object.insert("workingMemory".to_owned(), working_memory.clone());
        }
        let point_created = message_time(&point).ok_or_else(BranchError::point_not_found)?;
        let title = json_string(body, "title").unwrap_or_else(|| source.thread["title"].as_str().unwrap_or_default());
        let (thread, branch) = insert_branch(
            tx,
            scope,
            thread_id,
            &point,
            point_created,
            &resource,
            &title,
            &metadata,
            std::iter::repeat_with(|| uuid::Uuid::new_v4().to_string()),
        )
        .await?;
        let entry = Entry { thread: thread.clone(), branch: Some(branch.clone()) };
        Ok(json!({"thread":public_thread(&entry),"branch":public_branch(&branch)}))
    }
    .await;
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(error) => error.response(headers),
    }
}

pub(super) async fn parent_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    match lineage(pool, scope, thread_id).await {
        Ok(entries) if entries.len() > 1 => native_json(
            StatusCode::OK,
            public_thread(&entries[entries.len() - 2]),
            headers,
        ),
        Ok(_) => native_json(StatusCode::OK, Value::Null, headers),
        Err(error) => error.response(headers),
    }
}

pub(super) async fn branch_history(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    headers: &axum::http::HeaderMap,
) -> Response {
    match lineage(pool, scope, thread_id).await {
        Ok(entries) => {
            let history = entries.iter().map(|entry| json!({"thread":public_thread(entry),"branch":entry.branch.as_ref().map(public_branch)})).collect::<Vec<_>>();
            native_json(StatusCode::OK, json!({"history":history}), headers)
        }
        Err(error) => error.response(headers),
    }
}

pub(super) async fn list_branches(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    page: i64,
    per_page: Option<i64>,
    headers: &axum::http::HeaderMap,
) -> Response {
    let result: Result<Value, BranchError> = async {
        let entries = lineage(pool, scope, thread_id).await?;
        let parent = entries.last().ok_or_else(BranchError::missing_thread)?;
        let resource = parent.thread["resourceId"].as_str().unwrap_or_default();
        let rows = sqlx::query_as::<_, BranchRow>(&format!(
            r#"SELECT {},{} FROM scarlett_threads WHERE org_id=$1 AND project_id=$2 AND "resourceId"=$3 AND "parentThreadId"=$4 ORDER BY COALESCE("createdAtZ","createdAt"),id"#,
            memory_api::THREAD_JSON,
            BRANCH_COLUMNS,
        ))
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(resource)
        .bind(thread_id)
        .fetch_all(pool)
        .await
        .map_err(|_| BranchError::internal())?;
        let mut branches = Vec::new();
        for row in rows {
            let entry = entry_from_row(row)?;
            let Some(branch) = entry.branch.clone() else { continue };
            lineage(pool, scope, entry.thread["id"].as_str().unwrap_or_default()).await?;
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
