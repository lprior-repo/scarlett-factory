use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row, postgres::PgRow};
use ulid::Ulid;
use uuid::Uuid;

use super::{
    ApiRunError, Cursor, Identity, MAX_ALIAS_BYTES, MAX_KEY_BYTES, MAX_LABELS, MAX_SETTINGS,
    MAX_SOURCE_BYTES, MAX_TITLE_BYTES, PAGE_MAX, Page, PageRequest, Parent, Run, Scope, Start,
    alias, check_identity, check_object, status, ulid_to_uuid,
};
use crate::flow::owner;
use crate::flow::store::runs::Requested;

pub const GET_SQL: &str = "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3";

pub const LIST_FIRST_SQL: &str = "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2 AND ($3 OR m.archived_at IS NULL)
  ORDER BY m.created_at DESC, m.run_id DESC
  LIMIT $4";

pub const LIST_AFTER_SQL: &str = "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2 AND ($3 OR m.archived_at IS NULL)
    AND (m.created_at, m.run_id) < ($5, $6)
  ORDER BY m.created_at DESC, m.run_id DESC
  LIMIT $4";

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
    pool: &PgPool,
    scope: &Scope,
    parent: Option<&Parent>,
) -> Result<Option<Uuid>, ApiRunError> {
    let run = match parent {
        None => return Ok(None),
        Some(Parent::Ulid(ulid)) => ulid_to_uuid(*ulid),
        Some(Parent::Alias(name)) => alias::resolve(pool, scope, name).await?,
    };
    if !run_exists(pool, scope, run).await? {
        return Err(ApiRunError::NotFound);
    }
    Ok(Some(run))
}

fn start_error(error: sqlx::Error) -> ApiRunError {
    match &error {
        sqlx::Error::Protocol(message) if message == "start conflict" => ApiRunError::Conflict,
        sqlx::Error::Protocol(message)
            if message == "start row vanished after conflict"
                || message == "graph unavailable during start" =>
        {
            ApiRunError::Database(error.to_string())
        }
        sqlx::Error::Protocol(_) => ApiRunError::Invalid("source"),
        _ => ApiRunError::from(error),
    }
}

fn same_metadata(row: &PgRow, start: &Start, parent: Option<Uuid>) -> Result<bool, ApiRunError> {
    let title: String = row.try_get("title")?;
    let stored_parent: Option<Uuid> = row.try_get("parent_run")?;
    let labels: Value = row.try_get("labels")?;
    let settings: Value = row.try_get("settings")?;
    Ok(title == start.title
        && stored_parent == parent
        && labels == start.labels
        && settings == start.settings)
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
        key.push_str(&format!("{byte:02x}"));
    }
    key
}

pub async fn start(pool: &PgPool, scope: &Scope, mut start: Start) -> Result<Run, ApiRunError> {
    validate(&start)?;
    let parent = resolve_parent(pool, scope, start.parent.as_ref()).await?;
    let (flow_key, ulid) = match &start.identity {
        Identity::Key(key) => (flow_key(scope, "key", key), Ulid::new()),
        Identity::Ulid(ulid) => (flow_key(scope, "ulid", &ulid.to_string()), *ulid),
    };
    let created_at = DateTime::<Utc>::from(ulid.datetime());
    let requested = Requested {
        run_id: ulid_to_uuid(ulid),
        created_at,
    };
    let run = owner::start_yaml_with_id(
        pool,
        scope.project(),
        &flow_key,
        &start.source,
        std::mem::take(&mut start.context),
        None,
        Some(requested),
    )
    .await
    .map_err(start_error)?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, title, parent_run, labels, settings, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (org, project_id, run_id) DO NOTHING",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .bind(&start.title)
    .bind(parent)
    .bind(&start.labels)
    .bind(&start.settings)
    .bind(created_at)
    .execute(pool)
    .await?;
    let stored = sqlx::query(
        "SELECT title, parent_run, labels, settings FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_one(pool)
    .await?;
    if !same_metadata(&stored, &start, parent)? {
        return Err(ApiRunError::Conflict);
    }
    if let Some(name) = &start.alias {
        alias::attach(pool, scope, name, run).await?;
    }
    get(pool, scope, run).await
}

pub async fn run_exists(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<bool, ApiRunError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM public.scarlett_api_runs m
             JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
             WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
         )",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

fn decode(row: &PgRow) -> Result<Run, ApiRunError> {
    let status: String = row.try_get("status")?;
    Ok(Run {
        id: row.try_get("run_id")?,
        alias: row.try_get("alias")?,
        title: row.try_get("title")?,
        lifecycle: status::from_flow(&status)?,
        parent: row.try_get("parent_run")?,
        archived_at: row.try_get("archived_at")?,
        labels: row.try_get("labels")?,
        settings: row.try_get("settings")?,
        created_at: row.try_get("created_at")?,
    })
}

pub async fn get(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Run, ApiRunError> {
    let row = sqlx::query(GET_SQL)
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
    let query = match &request.after {
        None => sqlx::query(LIST_FIRST_SQL),
        Some(_) => sqlx::query(LIST_AFTER_SQL),
    }
    .bind(scope.org())
    .bind(scope.project())
    .bind(request.include_archived)
    .bind(fetch);
    let query = match &request.after {
        None => query,
        Some(cursor) => query.bind(cursor.created_at).bind(cursor.run_id),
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
