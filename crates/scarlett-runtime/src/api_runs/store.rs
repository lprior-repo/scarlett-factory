use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction, postgres::PgRow};
use ulid::Ulid;
use uuid::Uuid;

use super::{
    ApiRunError, Cursor, Identity, MAX_ALIAS_BYTES, MAX_KEY_BYTES, MAX_LABELS, MAX_SETTINGS,
    MAX_SOURCE_BYTES, MAX_TITLE_BYTES, PAGE_MAX, Page, PageRequest, Parent, Run, RunSource, Scope,
    Start, alias, check_identity, check_object, status, ulid_to_uuid, uuid_to_ulid,
};
use crate::flow::owner;
use crate::flow::store::runs::{BegunIn, Requested, StartError};

const RUN_COLUMNS: &str = "m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.created_at, f.status, m.workflow, m.source, m.context, m.engine_version,
    (SELECT a.alias FROM public.scarlett_api_run_alias a
      WHERE a.org = m.org AND a.project_id = m.project_id AND a.run_id = m.run_id
      ORDER BY a.alias LIMIT 1) AS alias";
const RUN_FROM: &str = "FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id";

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

fn workflow_name(source: &str) -> Result<String, ApiRunError> {
    let definition = owner::definition(source).map_err(|_| ApiRunError::Invalid("source"))?;
    definition
        .graph()
        .finish
        .map(|finish| definition.graph().nodes[finish.get() as usize].name.clone())
        .ok_or(ApiRunError::Invalid("source"))
}

pub async fn start(pool: &PgPool, scope: &Scope, mut start: Start) -> Result<Run, ApiRunError> {
    start.title = start.title.trim().to_owned();
    validate(&start)?;
    let workflow = workflow_name(&start.source)?;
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
    let mut tx = pool.begin().await?;
    let (run_id, was_replayed) = create_in(
        &mut tx, scope, &start, &workflow, &key, &digest, requested, true, None,
    )
    .await?;
    tx.commit().await?;
    let run_id = if was_replayed {
        replayed(pool, scope, &key, &digest)
            .await?
            .ok_or(ApiRunError::Conflict)?
    } else {
        run_id
    };
    get(pool, scope, run_id).await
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

#[derive(Clone, Debug, PartialEq)]
pub struct ControlRun {
    pub run: Run,
    pub retried_from: Option<Uuid>,
    pub superseded_by: Option<Uuid>,
}

pub(crate) async fn get_control_in(
    conn: &mut PgConnection,
    scope: &Scope,
    run: Uuid,
) -> Result<ControlRun, ApiRunError> {
    let query = format!(
        "SELECT {RUN_COLUMNS}, m.retried_from, m.superseded_by {RUN_FROM}
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3"
    );
    let row = sqlx::query(&query)
        .bind(scope.org())
        .bind(scope.project())
        .bind(run)
        .fetch_optional(conn)
        .await?
        .ok_or(ApiRunError::NotFound)?;
    let decoded = decode(&row)?;
    let retried_from = row.try_get::<Option<Uuid>, _>("retried_from")?;
    let superseded_by = row.try_get::<Option<Uuid>, _>("superseded_by")?;
    Ok(ControlRun {
        run: decoded,
        retried_from,
        superseded_by,
    })
}

#[allow(clippy::too_many_arguments)]
async fn create_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    start: &Start,
    workflow: &str,
    key: &str,
    digest: &[u8; 32],
    requested: Requested,
    submitted: bool,
    retry_source: Option<Uuid>,
) -> Result<(Uuid, bool), ApiRunError> {
    let parent = resolve_parent(&mut **tx, scope, start.parent.as_ref()).await?;
    let begun = owner::begin_yaml_in(
        tx,
        scope.project(),
        key,
        &start.source,
        start.context.clone(),
        Some(requested),
    )
    .await
    .map_err(start_error)?;
    let (run_id, created_at) = match begun {
        BegunIn::Fresh { run_id, created_at } => (run_id, created_at),
        BegunIn::Replayed(run_id) => return Ok((run_id, true)),
    };
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title, parent_run, labels, settings,
              created_at, workflow, source, context, engine_version, retried_from)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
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
    .bind(retry_source)
    .execute(&mut **tx)
    .await?;
    if let Some(source) = retry_source {
        let claimed = sqlx::query(
            "WITH claimed AS (
                 UPDATE public.scarlett_api_runs SET superseded_by = $4
                 WHERE org = $1 AND project_id = $2 AND run_id = $3 AND superseded_by IS NULL
                 RETURNING run_id
             ) SELECT count(*) FROM claimed",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(source)
        .bind(run_id)
        .fetch_one(&mut **tx)
        .await?
        .try_get::<i64, _>(0)?;
        if claimed != 1 {
            return Err(ApiRunError::Conflict);
        }
    } else if submitted {
        match owner::hold(tx, scope.project(), run_id, owner::HoldReason::Submitted).await? {
            owner::HoldChange::Changed => {}
            owner::HoldChange::Unchanged
            | owner::HoldChange::Missing
            | owner::HoldChange::Ended => return Err(ApiRunError::Conflict),
        }
    }
    if let Some(name) = &start.alias {
        alias::attach_in(tx, scope, name, run_id).await?;
    }
    Ok((run_id, false))
}

pub(crate) async fn retry_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    source: Uuid,
    new_id: Uuid,
) -> Result<Uuid, ApiRunError> {
    let row = sqlx::query(
        "SELECT f.status, m.archived_at, m.superseded_by, m.title, m.parent_run,
                m.labels, m.settings, m.source, m.context
         FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3
         FOR NO KEY UPDATE OF m, f",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(source)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    let flow_status: String = row.try_get("status")?;
    if !matches!(
        flow_status.as_str(),
        "success" | "failed" | "cancelled" | "halted"
    ) {
        return Err(ApiRunError::Active);
    }
    if row
        .try_get::<Option<DateTime<Utc>>, _>("archived_at")?
        .is_some()
        || row.try_get::<Option<Uuid>, _>("superseded_by")?.is_some()
    {
        return Err(ApiRunError::Conflict);
    }
    let parent = row.try_get::<Option<Uuid>, _>("parent_run")?;
    let ulid = uuid_to_ulid(new_id);
    check_ulid_in(tx, ulid).await?;
    let start = Start {
        identity: Identity::Ulid(ulid),
        source: row.try_get("source")?,
        context: row.try_get("context")?,
        title: row.try_get("title")?,
        parent: parent.map(|parent| Parent::Ulid(uuid_to_ulid(parent))),
        labels: row.try_get("labels")?,
        settings: row.try_get("settings")?,
        alias: None,
    };
    validate(&start)?;
    let workflow = workflow_name(&start.source)?;
    let identity = ulid.to_string();
    let key = flow_key(scope, "ulid", &identity);
    let digest = request_digest(&start, "ulid", &identity);
    let requested = Requested {
        run_id: new_id,
        created_at: DateTime::<Utc>::from(ulid.datetime()),
    };
    let (run_id, replayed) = create_in(
        tx,
        scope,
        &start,
        &workflow,
        &key,
        &digest,
        requested,
        false,
        Some(source),
    )
    .await?;
    if replayed || run_id != new_id {
        return Err(ApiRunError::Conflict);
    }
    let claimed: Option<Uuid> = sqlx::query_scalar(
        "SELECT superseded_by FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(source)
    .fetch_one(&mut **tx)
    .await?;
    if claimed != Some(new_id) {
        return Err(ApiRunError::Conflict);
    }
    Ok(run_id)
}

async fn check_ulid_in(tx: &mut Transaction<'_, Postgres>, ulid: Ulid) -> Result<(), ApiRunError> {
    if ulid.0 == 0 {
        return Err(ApiRunError::Invalid("ulid"));
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let ahead = DateTime::<Utc>::from(ulid.datetime()) - now;
    if ahead.num_milliseconds() > MAX_ULID_LEAD_MS {
        return Err(ApiRunError::Invalid("ulid"));
    }
    Ok(())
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
