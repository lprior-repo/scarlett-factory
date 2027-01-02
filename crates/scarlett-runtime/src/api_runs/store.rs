use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction, postgres::PgRow};
use ulid::Ulid;
use uuid::Uuid;

use super::definitions::Principal;
use super::{
    ApiRunError, Cursor, Identity, MAX_ALIAS_BYTES, MAX_KEY_BYTES, MAX_LABELS, MAX_SETTINGS,
    MAX_SOURCE_BYTES, MAX_TITLE_BYTES, PAGE_MAX, Page, PageRequest, Parent, Run, RunSource, Scope,
    Start, alias, check_identity, check_object, status, ulid_to_uuid, uuid_to_ulid,
};
use crate::flow::owner;
use crate::flow::store::runs::{Accepted, Requested, StartError};

pub const GET_SQL: &str = "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status, m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3";

pub const LIST_FIRST_ACTIVE_SQL: &str =
    "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status, m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2 AND m.archived_at IS NULL
    AND ($4::text IS NULL OR m.workflow = $4)
  ORDER BY m.created_at DESC, m.run_id DESC
  LIMIT $3";

pub const LIST_FIRST_ALL_SQL: &str =
    "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status, m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2
    AND ($4::text IS NULL OR m.workflow = $4)
  ORDER BY m.created_at DESC, m.run_id DESC
  LIMIT $3";

pub const LIST_AFTER_ACTIVE_SQL: &str =
    "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status, m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2 AND m.archived_at IS NULL
    AND (m.created_at, m.run_id) < ($4, $5)
    AND ($6::text IS NULL OR m.workflow = $6)
  ORDER BY m.created_at DESC, m.run_id DESC
  LIMIT $3";

pub const LIST_AFTER_ALL_SQL: &str =
    "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status, m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  WHERE m.org = $1 AND m.project_id = $2
    AND (m.created_at, m.run_id) < ($4, $5)
    AND ($6::text IS NULL OR m.workflow = $6)
  ORDER BY m.created_at DESC, m.run_id DESC
  LIMIT $3";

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

pub(crate) fn flow_key(scope: &Scope, kind: &str, identity: &str) -> Result<String, ApiRunError> {
    use std::fmt::Write;

    let mut hasher = Sha256::new();
    for part in [scope.org(), scope.project(), kind, identity] {
        hasher.update(part.len().to_string());
        hasher.update(":");
        hasher.update(part.as_bytes());
    }
    let mut key = String::with_capacity(68);
    key.push_str("api:");
    for byte in hasher.finalize() {
        write!(key, "{byte:02x}").map_err(|error| ApiRunError::Database(error.to_string()))?;
    }
    Ok(key)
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

pub(crate) fn request_digest(start: &Start, kind: &str, identity: &str) -> [u8; 32] {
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

const MAX_ULID_LEAD_MS: i64 = 24 * 60 * 60 * 1000;

async fn check_ulid(conn: &mut PgConnection, ulid: Ulid) -> Result<(), ApiRunError> {
    if ulid.0 == 0 {
        return Err(ApiRunError::Invalid("ulid"));
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(conn)
        .await?;
    let ahead = DateTime::<Utc>::from(ulid.datetime()) - now;
    if ahead.num_milliseconds() > MAX_ULID_LEAD_MS {
        return Err(ApiRunError::Invalid("ulid"));
    }
    Ok(())
}

fn workflow_name(source: &str) -> Result<String, ApiRunError> {
    let document = scarlett_flow::yaml_guard::parse(source)
        .map_err(|_| ApiRunError::Invalid("source"))?;
    if let Some(name) = document.value.get("name").and_then(Value::as_str)
        && !name.trim().is_empty()
    {
        return Ok(name.to_owned());
    }
    let definition = owner::definition(source).map_err(|_| ApiRunError::Invalid("source"))?;
    let graph = definition.graph();
    graph.finish.or_else(|| graph.entries.first().copied())
        .and_then(|id| graph.nodes.get(id.as_usize()))
        .map(|node| node.name.clone())
        .ok_or(ApiRunError::Invalid("source"))
}

pub async fn start(pool: &PgPool, scope: &Scope, start: Start) -> Result<Run, ApiRunError> {
    start_with_principal(pool, scope, start, None).await
}

pub async fn start_with_principal(
    pool: &PgPool,
    scope: &Scope,
    start: Start,
    principal: Option<&Principal>,
) -> Result<Run, ApiRunError> {
    let mut tx = pool.begin().await?;
    let run_id = accept_in(&mut tx, scope, start, principal).await?;
    tx.commit().await?;
    get(pool, scope, run_id).await
}

pub async fn accept_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    mut start: Start,
    principal: Option<&Principal>,
) -> Result<Uuid, ApiRunError> {
    start.title = start.title.trim().to_owned();
    validate(&start)?;
    let workflow = workflow_name(&start.source)?;
    let ulid_text;
    let (kind, identity, ulid) = match &start.identity {
        Identity::Key(key) => ("key", key.as_str(), Ulid::new()),
        Identity::Ulid(ulid) => {
            check_ulid(&mut **tx, *ulid).await?;
            ulid_text = ulid.to_string();
            ("ulid", ulid_text.as_str(), *ulid)
        }
    };
    let key = flow_key(scope, kind, identity)?;
    let digest = request_digest(&start, kind, identity);
    let requested = Requested {
        run_id: ulid_to_uuid(ulid),
        created_at: DateTime::<Utc>::from(ulid.datetime()),
    };
    let accepted = owner::begin_yaml_in(
        tx,
        scope.project(),
        &key,
        &start.source,
        start.context.clone(),
        Some(requested),
    )
    .await
    .map_err(start_error)?;
    let run_id = accepted.run_id;
    insert_accepted(tx, scope, &start, &workflow, &digest, principal, accepted).await?;
    Ok(run_id)
}

pub async fn source(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<RunSource, ApiRunError> {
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
        workflow: row
            .try_get::<Option<String>, _>("workflow")?
            .ok_or(ApiRunError::NotFound)?,
        source: row
            .try_get::<Option<String>, _>("source")?
            .ok_or(ApiRunError::NotFound)?,
        context: row
            .try_get::<Option<Value>, _>("context")?
            .unwrap_or(Value::Null),
        engine_version: row
            .try_get::<Option<i32>, _>("engine_version")?
            .ok_or(ApiRunError::NotFound)?,
    })
}

pub async fn list_workflow(
    pool: &PgPool,
    scope: &Scope,
    workflow: &str,
    request: &PageRequest,
) -> Result<Page, ApiRunError> {
    check_identity(workflow, MAX_KEY_BYTES, "workflow")?;
    let mut filtered = request.clone();
    filtered.workflow = Some(workflow.to_owned());
    list(pool, scope, &filtered).await
}

async fn insert_accepted(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    start: &Start,
    workflow: &str,
    digest: &[u8; 32],
    principal: Option<&Principal>,
    accepted: Accepted,
) -> Result<(), ApiRunError> {
    let existing = sqlx::query(
        "SELECT request_digest FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3 FOR UPDATE",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(accepted.run_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(row) = existing {
        let stored: Vec<u8> = row.try_get("request_digest")?;
        if stored.as_slice() != digest {
            return Err(ApiRunError::Conflict);
        }
        return Ok(());
    }
    let parent = resolve_parent(&mut **tx, scope, start.parent.as_ref()).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title, parent_run, labels, settings,
              created_at, workflow, source, context, engine_version, flow_graph_digest, started_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(accepted.run_id)
    .bind(digest.as_slice())
    .bind(&start.title)
    .bind(parent)
    .bind(&start.labels)
    .bind(&start.settings)
    .bind(accepted.created_at)
    .bind(workflow)
    .bind(&start.source)
    .bind(&start.context)
    .bind(crate::flow::owner::ENGINE_VERSION)
    .bind(accepted.graph_digest.as_slice())
    .bind(match principal {
        Some(principal) => serde_json::to_value(principal)
            .map_err(|error| ApiRunError::Database(error.to_string()))?,
        None => Value::Null,
    })
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_changes (org, project_id, run_id)
         VALUES ($1, $2, $3)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(accepted.run_id)
    .execute(&mut **tx)
    .await?;
    if let Some(name) = &start.alias {
        alias::attach_in(&mut **tx, scope, name, accepted.run_id).await?;
    }
    if accepted.fresh {
        match owner::hold(
            tx,
            scope.project(),
            accepted.run_id,
            owner::HoldReason::Submitted,
        )
        .await?
        {
            owner::HoldChange::Changed | owner::HoldChange::Unchanged => {}
            owner::HoldChange::Missing | owner::HoldChange::Ended => {
                return Err(ApiRunError::Conflict);
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct ControlRun {
    pub run: Run,
    pub retried_from: Option<Uuid>,
    pub superseded_by: Option<Uuid>,
}

pub async fn get_control_in(
    conn: &mut PgConnection,
    scope: &Scope,
    run: Uuid,
) -> Result<ControlRun, ApiRunError> {
    let row = sqlx::query(
        "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
                m.settings, m.created_at, f.status, m.workflow, m.source, m.context,
                m.engine_version, m.retried_from, m.superseded_by,
                (SELECT a.alias FROM public.scarlett_api_run_alias a
                  WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
                  ORDER BY a.alias LIMIT 1) AS alias
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_optional(conn)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    Ok(ControlRun {
        run: decode(&row)?,
        retried_from: row.try_get("retried_from")?,
        superseded_by: row.try_get("superseded_by")?,
    })
}

pub async fn retry_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    source_id: Uuid,
    new_id: Uuid,
    actor: &super::control::Actor,
) -> Result<(), ApiRunError> {
    if source_id == new_id {
        return Err(ApiRunError::Conflict);
    }
    let source = sqlx::query(
        "SELECT f.status, m.archived_at, m.title, m.parent_run, m.labels, m.settings,
                m.source, m.context, m.started_by
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
         FOR SHARE OF m, f",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(source_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    let status: String = source.try_get("status")?;
    if !matches!(
        status.as_str(),
        "success" | "failed" | "cancelled" | "halted"
    ) {
        return Err(ApiRunError::Active);
    }
    if source
        .try_get::<Option<DateTime<Utc>>, _>("archived_at")?
        .is_some()
    {
        return Err(ApiRunError::Conflict);
    }
    let new_ulid = uuid_to_ulid(new_id);
    check_ulid(&mut **tx, new_ulid).await?;
    let parent = source.try_get::<Option<Uuid>, _>("parent_run")?;
    let mut start = Start {
        identity: Identity::Ulid(new_ulid),
        source: source
            .try_get::<Option<String>, _>("source")?
            .ok_or(ApiRunError::NotFound)?,
        context: source.try_get("context")?,
        title: source.try_get("title")?,
        parent: parent.map(|run| Parent::Ulid(uuid_to_ulid(run))),
        labels: source.try_get("labels")?,
        settings: source.try_get("settings")?,
        alias: None,
    };
    start.title = start.title.trim().to_owned();
    validate(&start)?;
    let workflow = workflow_name(&start.source)?;
    let identity = new_ulid.to_string();
    let key = flow_key(scope, "ulid", &identity)?;
    let digest = request_digest(&start, "ulid", &identity);
    let requested = Requested {
        run_id: new_id,
        created_at: DateTime::<Utc>::from(new_ulid.datetime()),
    };
    let accepted = owner::begin_yaml_in(
        tx,
        scope.project(),
        &key,
        &start.source,
        start.context.clone(),
        Some(requested),
    )
    .await
    .map_err(start_error)?;
    if !accepted.fresh || accepted.run_id != new_id {
        return Err(ApiRunError::Conflict);
    }
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title, parent_run, labels, settings,
              created_at, workflow, source, context, engine_version, flow_graph_digest,
              started_by, retried_from)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(new_id)
    .bind(digest.as_slice())
    .bind(&start.title)
    .bind(parent)
    .bind(&start.labels)
    .bind(&start.settings)
    .bind(accepted.created_at)
    .bind(&workflow)
    .bind(&start.source)
    .bind(&start.context)
    .bind(crate::flow::owner::ENGINE_VERSION)
    .bind(accepted.graph_digest.as_slice())
    .bind(source.try_get::<Value, _>("started_by")?)
    .bind(source_id)
    .execute(&mut **tx)
    .await?;
    owner::record_intervention(tx, scope.project(), source_id, None, "manual retry", actor).await?;
    Ok(())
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
             JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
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
        workflow: row.try_get("workflow")?,
        source: row.try_get("source")?,
        context: row.try_get("context")?,
        engine_version: row.try_get("engine_version")?,
    })
}

pub async fn get(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Run, ApiRunError> {
    get_in(&mut *pool.acquire().await?, scope, run).await
}

pub(crate) async fn get_in(
    conn: &mut PgConnection,
    scope: &Scope,
    run: Uuid,
) -> Result<Run, ApiRunError> {
    let row = sqlx::query(GET_SQL)
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .fetch_optional(conn)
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
    if let Some(workflow) = &request.workflow {
        check_identity(workflow, MAX_KEY_BYTES, "workflow")?;
    }
    let fetch = i64::try_from(request.limit + 1).map_err(|_| ApiRunError::TooLarge("limit"))?;
    let query = match (&request.after, request.include_archived) {
        (None, false) => sqlx::query(LIST_FIRST_ACTIVE_SQL),
        (None, true) => sqlx::query(LIST_FIRST_ALL_SQL),
        (Some(_), false) => sqlx::query(LIST_AFTER_ACTIVE_SQL),
        (Some(_), true) => sqlx::query(LIST_AFTER_ALL_SQL),
    }
    .bind(scope.org())
    .bind(scope.project())
    .bind(fetch);
    let query = match &request.after {
        None => query.bind(request.workflow.as_deref()),
        Some(cursor) => query
            .bind(cursor.created_at)
            .bind(cursor.run_id)
            .bind(request.workflow.as_deref()),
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
