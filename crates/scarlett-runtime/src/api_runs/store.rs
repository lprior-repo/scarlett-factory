use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};
use ulid::Ulid;
use uuid::Uuid;

use super::{
    ApiRunError, Cursor, Identity, MAX_ALIAS_BYTES, MAX_KEY_BYTES, MAX_LABELS, MAX_SETTINGS,
    MAX_SOURCE_BYTES, MAX_TITLE_BYTES, PAGE_MAX, Page, PageRequest, Parent, Run, RunSource,
    RunStatus, Scope, Start, uuid_to_ulid,
    alias, check_identity, check_object, status, ulid_to_uuid,
};
use crate::flow::owner;
use crate::flow::store::runs::{Begun, Fresh, Requested, StartError};

const RUN_COLUMNS: &str = "m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at,
    CASE
      WHEN m.control_status IN ('submitted', 'pending', 'paused', 'failed', 'dead', 'succeeded')
        THEN m.control_status
      WHEN f.status IS NOT NULL THEN f.status
      ELSE NULLIF(m.control_status, '')
    END AS status,
    m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias";
const RUN_FROM: &str = "FROM public.scarlett_api_runs m
  LEFT JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id";

fn validate(start: &Start) -> Result<(), ApiRunError> {
    if let Identity::Key(key) = &start.identity {
        check_identity(key, MAX_KEY_BYTES, "key")?;
    }
    check_identity(&start.title, MAX_TITLE_BYTES, "title")?;
    check_object(&start.labels, MAX_LABELS, "labels")?;
    check_object(&start.settings, MAX_SETTINGS, "settings")?;
    if start.source.trim().is_empty() {
        return Err(ApiRunError::Invalid("source"));
    }
    if start.source.len() > MAX_SOURCE_BYTES {
        return Err(ApiRunError::TooLarge("source"));
    }
    if let Some(name) = &start.alias {
        check_identity(name, MAX_ALIAS_BYTES, "alias")?;
    }
    if let Some(Parent::Alias(name)) = &start.parent {
        check_identity(name, MAX_ALIAS_BYTES, "parent")?;
    }
    Ok(())
}

async fn resolve_parent(
    conn: &mut PgConnection,
    scope: &Scope,
    parent: Option<&Parent>,
) -> Result<Option<Uuid>, ApiRunError> {
    let run = match parent {
        None => return Ok(None),
        Some(Parent::Ulid(ulid)) => ulid_to_uuid(*ulid),
        Some(Parent::Alias(name)) => alias::resolve_in(conn, scope, name).await?,
    };
    if !run_exists_in(conn, scope, run).await? {
        return Err(ApiRunError::NotFound);
    }
    Ok(Some(run))
}

fn start_error(error: StartError) -> ApiRunError {
    match error {
        StartError::InvalidArguments | StartError::Source(_) => ApiRunError::Invalid("source"),
        StartError::Context(_) => ApiRunError::Invalid("context"),
        StartError::ContextTooLarge => ApiRunError::TooLarge("context"),
        StartError::Conflict => ApiRunError::Conflict,
        StartError::Retired => ApiRunError::Unavailable("engine version is not accepting runs"),
        StartError::GraphUnavailable => ApiRunError::Unavailable("workflow graph"),
        StartError::RowVanished => ApiRunError::Unavailable("run vanished during start"),
        StartError::Database(error) => ApiRunError::from(error),
    }
}

pub(crate) fn flow_key(scope: &Scope, kind: &str, identity: &str) -> String {
    let mut hasher = Sha256::new();
    for part in [scope.org(), scope.project(), kind, identity] {
        hasher.update(part.len().to_string());
        hasher.update(":");
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut key = String::with_capacity(4 + digest.len() * 2);
    key.push_str("api:");
    for byte in digest {
        use std::fmt::Write;
        write!(key, "{byte:02x}").expect("writing to a string cannot fail");
    }
    key
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            out.push('{');
            for (key, entry) in entries {
                out.push_str(&format!("{key:?}:"));
                canonical(entry, out);
                out.push(',');
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for item in items {
                canonical(item, out);
                out.push(',');
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

fn request_digest(start: &Start, kind: &str, identity: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    let mut field = |text: &str| {
        hasher.update(text.len().to_string());
        hasher.update(":");
        hasher.update(text.as_bytes());
    };
    field("api-run-start-v1");
    field(kind);
    field(identity);
    field(&start.source);
    for value in [&start.context, &start.labels, &start.settings] {
        let mut text = String::new();
        canonical(value, &mut text);
        field(&text);
    }
    field(&start.title);
    match &start.parent {
        None => field("parent:none"),
        Some(Parent::Ulid(ulid)) => field(&format!("parent:ulid:{ulid}")),
        Some(Parent::Alias(name)) => field(&format!("parent:alias:{name}")),
    }
    match &start.alias {
        None => field("alias:none"),
        Some(name) => field(&format!("alias:{name}")),
    }
    hasher.finalize().into()
}

async fn replayed(
    pool: &PgPool,
    scope: &Scope,
    flow_key: &str,
    digest: &[u8; 32],
) -> Result<Option<Uuid>, ApiRunError> {
    let rows = sqlx::query(
        "SELECT m.run_id, m.request_digest
         FROM flow.run f
         JOIN public.scarlett_api_runs m ON m.run_id = f.run_id
         WHERE f.project_id = $1 AND f.start_key = $2 AND m.org = $3 AND m.project_id = $1",
    )
    .bind(scope.project())
    .bind(flow_key)
    .bind(scope.org())
    .fetch_all(pool)
    .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if rows.len() != 1 {
        return Err(ApiRunError::Database("duplicate API run identity".into()));
    }
    let stored: Vec<u8> = row.try_get("request_digest")?;
    if stored.as_slice() != digest {
        return Err(ApiRunError::Conflict);
    }
    Ok(Some(row.try_get("run_id")?))
}

const MAX_ULID_LEAD_MS: i64 = 24 * 60 * 60 * 1000;

async fn check_ulid(pool: &PgPool, ulid: Ulid) -> Result<(), ApiRunError> {
    if ulid.0 == 0 {
        return Err(ApiRunError::Invalid("ulid"));
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(pool)
        .await?;
    let ahead = DateTime::<Utc>::from(ulid.datetime()) - now;
    if ahead.num_milliseconds() > MAX_ULID_LEAD_MS {
        return Err(ApiRunError::Invalid("ulid"));
    }
    Ok(())
}

pub async fn start(pool: &PgPool, scope: &Scope, mut start: Start) -> Result<Run, ApiRunError> {
    start.title = start.title.trim().to_owned();
    validate(&start)?;
    let ulid_text;
    let (kind, identity, ulid) = match &start.identity {
        Identity::Key(key) => ("key", key.as_str(), Ulid::new()),
        Identity::Ulid(ulid) => {
            check_ulid(pool, *ulid).await?;
            ulid_text = ulid.to_string();
            ("ulid", ulid_text.as_str(), *ulid)
        }
    };
    let key = flow_key(scope, kind, identity);
    let digest = request_digest(&start, kind, identity);
    if let Some(run) = replayed(pool, scope, &key, &digest).await? {
        return get(pool, scope, run).await;
    }
    let requested = Requested {
        run_id: ulid_to_uuid(ulid),
        created_at: DateTime::<Utc>::from(ulid.datetime()),
    };
    let begun = owner::begin_yaml(
        pool,
        scope.project(),
        &key,
        &start.source,
        std::mem::take(&mut start.context),
        Some(requested),
    )
    .await;
    let fresh = match begun {
        Ok(Begun::Fresh(fresh)) => *fresh,
        Ok(Begun::Replayed(_)) | Err(StartError::Conflict) => {
            return match replayed(pool, scope, &key, &digest).await? {
                Some(run) => get(pool, scope, run).await,
                None => Err(ApiRunError::Conflict),
            };
        }
        Err(error) => return Err(start_error(error)),
    };
    let run_id = insert_fresh(fresh, scope, &start, &digest).await?;
    get(pool, scope, run_id).await
}

async fn insert_submitted(
    conn: &mut PgConnection,
    scope: &Scope,
    start: &Start,
    workflow: &str,
    run_id: Uuid,
    created_at: DateTime<Utc>,
    digest: &[u8; 32],
    idempotency_key: Option<&str>,
    retried_from: Option<Uuid>,
) -> Result<bool, ApiRunError> {
    let parent = resolve_parent(conn, scope, start.parent.as_ref()).await?;
    let inserted = sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title, parent_run, labels, settings,
              created_at, control_status, workflow, source, context, engine_version,
              idempotency_key, retried_from)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'submitted', $10, $11, $12, $13, $14, $15)
         ON CONFLICT DO NOTHING
         RETURNING run_id",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .bind(digest.as_slice())
    .bind(&start.title)
    .bind(parent)
    .bind(&start.labels)
    .bind(&start.settings)
    .bind(created_at)
    .bind(workflow)
    .bind(&start.source)
    .bind(&start.context)
    .bind(crate::flow::owner::ENGINE_VERSION)
    .bind(idempotency_key)
    .bind(retried_from)
    .fetch_optional(&mut *conn)
    .await?;
    if inserted.is_none() {
        return Ok(false);
    }
    if let Some(name) = &start.alias {
        alias::attach_in(conn, scope, name, run_id).await?;
    }
    Ok(true)
}

async fn submitted_replay(
    conn: &mut PgConnection,
    scope: &Scope,
    key: &str,
    digest: &[u8; 32],
) -> Result<Option<Uuid>, ApiRunError> {
    let row = sqlx::query(
        "SELECT run_id, request_digest FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND idempotency_key = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(key)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let stored: Vec<u8> = row.try_get("request_digest")?;
    if stored.as_slice() != digest {
        return Err(ApiRunError::Conflict);
    }
    Ok(Some(row.try_get("run_id")?))
}

pub async fn create_submitted(
    pool: &PgPool,
    scope: &Scope,
    mut start: Start,
    workflow: &str,
) -> Result<Run, ApiRunError> {
    start.title = start.title.trim().to_owned();
    validate(&start)?;
    check_identity(workflow, MAX_KEY_BYTES, "workflow")?;
    owner::definition(&start.source).map_err(|_| ApiRunError::Invalid("source"))?;
    let ulid = match &start.identity {
        Identity::Key(_) => Ulid::new(),
        Identity::Ulid(ulid) => *ulid,
    };
    check_ulid(pool, ulid).await?;
    let run_id = ulid_to_uuid(ulid);
    let owned_identity;
    let (kind, identity, idempotency_key) = match &start.identity {
        Identity::Key(key) => ("key", key.as_str(), Some(format!("key:{key}"))),
        Identity::Ulid(ulid) => {
            owned_identity = ulid.to_string();
            ("ulid", owned_identity.as_str(), Some(format!("ulid:{ulid}")))
        }
    };
    let digest = request_digest(&start, kind, identity);
    let mut tx = pool.begin().await?;
    if let Some(key) = idempotency_key.as_deref()
        && let Some(existing) = submitted_replay(&mut tx, scope, key, &digest).await?
    {
        tx.rollback().await?;
        return get(pool, scope, existing).await;
    }
    let inserted = insert_submitted(
        &mut tx,
        scope,
        &start,
        workflow,
        run_id,
        DateTime::<Utc>::from(ulid.datetime()),
        &digest,
        idempotency_key.as_deref(),
        None,
    )
    .await?;
    if !inserted {
        let existing = match idempotency_key.as_deref() {
            Some(key) => submitted_replay(&mut tx, scope, key, &digest).await?,
            None => None,
        }
        .ok_or(ApiRunError::Conflict)?;
        tx.rollback().await?;
        return get(pool, scope, existing).await;
    }
    tx.commit().await?;
    get(pool, scope, run_id).await
}

pub async fn start_submitted(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
) -> Result<Run, ApiRunError> {
    let definition = source(pool, scope, run).await?;
    let key = flow_key(scope, "control", &run.to_string());
    let begun = owner::begin_yaml(
        pool,
        scope.project(),
        &key,
        &definition.source,
        definition.context,
        Some(Requested {
            run_id: run,
            created_at: Utc::now(),
        }),
    )
    .await;
    let mut fresh = match begun {
        Ok(Begun::Fresh(fresh)) => *fresh,
        Ok(Begun::Replayed(_)) => return get(pool, scope, run).await,
        Err(StartError::Conflict) => return Err(ApiRunError::Conflict),
        Err(error) => return Err(start_error(error)),
    };
    let claimed = sqlx::query(
         "UPDATE public.scarlett_api_runs SET control_status = 'runnable'
         WHERE org = $1 AND project_id = $2 AND run_id = $3
           AND control_status IN ('submitted', 'pending')",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .execute(&mut *fresh.tx)
    .await?;
    if claimed.rows_affected() != 1 {
        return Err(ApiRunError::Conflict);
    }
    fresh.tx.commit().await?;
    get(pool, scope, run).await
}

pub async fn retry(
    pool: &PgPool,
    scope: &Scope,
    source_run: Uuid,
    new_run: Uuid,
) -> Result<Uuid, ApiRunError> {
    let current = get(pool, scope, source_run).await?;
    let definition = source(pool, scope, source_run).await?;
    if !current.lifecycle.is_terminal() || current.archived_at.is_some() {
        return Err(ApiRunError::Conflict);
    }
    let start = Start {
        identity: Identity::Ulid(uuid_to_ulid(new_run)),
        source: definition.source,
        context: definition.context,
        title: current.title,
        parent: current.parent.map(|parent| Parent::Ulid(uuid_to_ulid(parent))),
        labels: current.labels,
        settings: current.settings,
        alias: None,
    };
    let ulid = uuid_to_ulid(new_run);
    check_ulid(pool, ulid).await?;
    let identity = ulid.to_string();
    let digest = request_digest(&start, "ulid", &identity);
    let mut tx = pool.begin().await?;
    let inserted = insert_submitted(
        &mut tx,
        scope,
        &start,
        &definition.workflow,
        new_run,
        DateTime::<Utc>::from(ulid.datetime()),
        &digest,
        None,
        Some(source_run),
    )
    .await?;
    if !inserted {
        let existing = sqlx::query(
            "SELECT request_digest, retried_from FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(new_run)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiRunError::Conflict)?;
        let stored: Vec<u8> = existing.try_get("request_digest")?;
        let lineage: Option<Uuid> = existing.try_get("retried_from")?;
        if stored.as_slice() != digest.as_slice() || lineage != Some(source_run) {
            return Err(ApiRunError::Conflict);
        }
    }
    let updated = sqlx::query(
        "UPDATE public.scarlett_api_runs
         SET superseded_by = $4, revision = revision + 1
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(source_run)
    .bind(new_run)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiRunError::NotFound);
    }
    tx.commit().await?;
    start_submitted(pool, scope, new_run).await?;
    Ok(new_run)
}

pub async fn source(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
) -> Result<RunSource, ApiRunError> {
    let row = sqlx::query(
        "SELECT workflow, source, context, engine_version FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(pool)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    Ok(RunSource {
        workflow: row.try_get::<Option<String>, _>("workflow")?.ok_or(ApiRunError::NotFound)?,
        source: row.try_get::<Option<String>, _>("source")?.ok_or(ApiRunError::NotFound)?,
        context: row.try_get::<Option<Value>, _>("context")?.unwrap_or(Value::Null),
        engine_version: row.try_get::<Option<i32>, _>("engine_version")?.ok_or(ApiRunError::NotFound)?,
    })
}

pub async fn list_workflow(
    pool: &PgPool,
    scope: &Scope,
    workflow: &str,
    request: &PageRequest,
) -> Result<Page, ApiRunError> {
    let mut filtered = request.clone();
    filtered.workflow = Some(workflow.to_owned());
    list(pool, scope, &filtered).await
}

async fn insert_fresh(
    fresh: Fresh,
    scope: &Scope,
    start: &Start,
    digest: &[u8; 32],
) -> Result<Uuid, ApiRunError> {
    let Fresh {
        mut tx,
        run_id,
        created_at,
    } = fresh;
    let parent = resolve_parent(&mut tx, scope, start.parent.as_ref()).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title, parent_run, labels, settings, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .bind(digest.as_slice())
    .bind(&start.title)
    .bind(parent)
    .bind(&start.labels)
    .bind(&start.settings)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;
    if let Some(name) = &start.alias {
        alias::attach_in(&mut tx, scope, name, run_id).await?;
    }
    tx.commit().await?;
    Ok(run_id)
}

pub async fn run_exists(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<bool, ApiRunError> {
    run_exists_in(&mut *pool.acquire().await?, scope, run).await
}

async fn run_exists_in(
    conn: &mut PgConnection,
    scope: &Scope,
    run: Uuid,
) -> Result<bool, ApiRunError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM public.scarlett_api_runs m
             WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
         )",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_one(conn)
    .await?;
    Ok(exists)
}

fn decode(row: &PgRow) -> Result<Run, ApiRunError> {
    let status: Option<String> = row.try_get("status")?;
    let lifecycle = match status.as_deref() {
        None | Some("") | Some("submitted") | Some("pending") | Some("paused") => {
            if status.as_deref() == Some("paused") {
                RunStatus::Running
            } else {
                RunStatus::Submitted
            }
        }
        Some("failed") => RunStatus::Failed(super::FailureReason::WorkflowError),
        Some("dead") => RunStatus::Failed(super::FailureReason::Terminated),
        Some("succeeded") => RunStatus::Succeeded,
        Some(status) => status::from_flow(status)?,
    };
    Ok(Run {
        id: row.try_get("run_id")?,
        alias: row.try_get("alias")?,
        title: row.try_get("title")?,
        lifecycle,
        parent: row.try_get("parent_run")?,
        archived_at: row.try_get("archived_at")?,
        labels: row.try_get("labels")?,
        settings: row.try_get("settings")?,
        created_at: row.try_get("created_at")?,
        workflow: row.try_get("workflow")?,
        source: row.try_get("source")?,
        context: row.try_get("context")?,
        engine_version: row.try_get("engine_version")?,
    })
}

pub async fn get(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Run, ApiRunError> {
    let sql = format!("SELECT {RUN_COLUMNS} {RUN_FROM} WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3");
    let row = sqlx::query(&sql)
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .fetch_optional(pool)
        .await?
        .ok_or(ApiRunError::NotFound)?;
    decode(&row)
}

pub async fn list(
    pool: &PgPool,
    scope: &Scope,
    request: &PageRequest,
) -> Result<Page, ApiRunError> {
    if request.limit == 0 {
        return Err(ApiRunError::Invalid("limit"));
    }
    if request.limit > PAGE_MAX {
        return Err(ApiRunError::TooLarge("limit"));
    }
    let fetch = i64::try_from(request.limit + 1).map_err(|_| ApiRunError::TooLarge("limit"))?;
    let archived = if request.include_archived {
        ""
    } else {
        "AND m.archived_at IS NULL"
    };
    let after = if request.after.is_some() {
        "AND (m.created_at, m.run_id) < ($4, $5)"
    } else {
        ""
    };
    let workflow = if request.workflow.is_some() { "AND m.workflow = $6" } else { "" };
    let sql = format!(
        "SELECT {RUN_COLUMNS} {RUN_FROM}
         WHERE m.org = $1 AND m.project_id = $2 {archived} {after} {workflow}
         ORDER BY m.created_at DESC, m.run_id DESC LIMIT $3"
    );
    let query = sqlx::query(&sql)
        .bind(scope.org())
        .bind(scope.project())
        .bind(fetch);
    let query = match &request.after {
        None => query,
        Some(cursor) => query.bind(cursor.created_at).bind(cursor.run_id),
    };
    let query = match &request.workflow {
        None => query,
        Some(workflow) => query.bind(workflow),
    };
    let rows = query.fetch_all(pool).await?;
    let has_more = rows.len() > request.limit;
    let runs = rows
        .iter()
        .take(request.limit)
        .map(decode)
        .collect::<Result<Vec<_>, _>>()?;
    let next = match (has_more, runs.last()) {
        (true, Some(last)) => Some(Cursor {
            created_at: last.created_at,
            run_id: last.id,
        }),
        _ => None,
    };
    Ok(Page { runs, next })
}
