use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgRow};

#[derive(Clone, Copy, Debug)]
pub struct ProjectRef<'a> {
    pub org_id: &'a str,
    pub project_id: &'a str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredEvent {
    pub id: i64,
    pub at: String,
    pub data: Value,
}

pub async fn read_events(
    pool: &PgPool,
    project: ProjectRef<'_>,
    kinds: &[&str],
    after: i64,
    limit: i64,
    max_age_ms: Option<i64>,
) -> Result<Vec<StoredEvent>, sqlx::Error> {
    sqlx::query(
        r#"
        SELECT id,
            to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS at,
            jsonb_strip_nulls(jsonb_build_object(
                'kind', kind, 'cardId', card_id, 'workItemId', work_item_id, 'board', board,
                'phase', phase, 'actor', actor, 'runId', run_id, 'role', role,
                'attempt', attempt, 'outcome', outcome, 'failureClass', failure_class,
                'model', model, 'tokens', tokens, 'costUsd', cost_usd
            )) || jsonb_build_object('detail', detail) AS data
        FROM scarlett.event
        WHERE org_id = $1 AND factory_project_id = $2 AND kind = ANY($3) AND id > $4
          AND ($6::bigint IS NULL OR at >= now() - $6 * interval '1 millisecond')
        ORDER BY id
        LIMIT $5
        "#,
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(kinds)
    .bind(after)
    .bind(limit)
    .bind(max_age_ms)
    .try_map(|row: PgRow| {
        Ok(StoredEvent {
            id: row.try_get("id")?,
            at: row.try_get("at")?,
            data: row.try_get("data")?,
        })
    })
    .fetch_all(pool)
    .await
}

pub async fn last_event_id(
    pool: &PgPool,
    project: ProjectRef<'_>,
    kinds: &[&str],
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(max(id), 0) FROM scarlett.event
         WHERE org_id = $1 AND factory_project_id = $2 AND kind = ANY($3)",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(kinds)
    .fetch_one(pool)
    .await
}

pub async fn project_repository_ids(
    pool: &PgPool,
    project: ProjectRef<'_>,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT repository.id::text
         FROM projects project
         JOIN factory_project_source_control_connections connection
           ON connection.factory_project_id = project.id::text
         JOIN factory_project_repositories repository
           ON repository.connection_id = connection.id::text
         WHERE project.org_id = $1 AND project.id::text = $2
         ORDER BY repository.id",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .fetch_all(pool)
    .await
}

#[derive(Debug)]
pub struct NewTask<'a> {
    pub task_key: &'a str,
    pub server_id: &'a str,
    pub surface: &'a str,
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub principal_key: &'a str,
    pub client_label: Option<&'a str>,
    pub ttl_ms: i64,
    pub owner_id: &'a str,
    pub lease_ms: i64,
}

#[derive(Debug, Default)]
pub struct TaskFilter<'a> {
    pub limit: i64,
    pub cursor: Option<&'a str>,
    pub status: Option<&'a str>,
    pub surface: Option<&'a str>,
    pub principal_key: Option<&'a str>,
    pub client_label: Option<&'a str>,
    pub task_key: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Working,
    InputRequired,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::InputRequired => "input_required",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Result<Self, sqlx::Error> {
        match value {
            "working" => Ok(Self::Working),
            "input_required" => Ok(Self::InputRequired),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(sqlx::Error::Decode(
                format!("unknown MCP task status {other}").into(),
            )),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StoredTask {
    pub task_key: String,
    pub surface: String,
    pub workflow_name: String,
    pub run_id: String,
    pub principal_key: String,
    pub client_label: Option<String>,
    pub status: TaskStatus,
    pub failure: Option<String>,
    pub created_at: String,
    pub last_updated_at: String,
    pub expires_at: String,
    pub ttl_ms: i64,
    pub age_ms: i64,
}

const TASKS: &str = r#"
    SELECT task.task_key, task.surface, task.workflow_name, task.run_id, task.principal_key,
        task.client_label, task.created_at, state.status,
        CASE WHEN state.status <> 'failed' THEN NULL
             WHEN task.start_error IS NOT NULL THEN task.start_error
             WHEN run.status IN ('failed', 'tripwire', 'bailed') THEN NULL
             WHEN run.run_id IS NULL THEN 'The workflow run behind this task no longer exists'
             ELSE 'Task expired' END AS failure,
        to_char(task.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created,
        to_char(GREATEST(task.created_at, run."updatedAtZ", task.cancelled_at) AT TIME ZONE 'UTC',
            'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated,
        to_char(task.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS expires,
        round(extract(epoch FROM task.expires_at - task.created_at) * 1000)::bigint AS ttl_ms,
        round(extract(epoch FROM now() - task.created_at) * 1000)::bigint AS age_ms
    FROM public.scarlett_mcp_tasks task
    LEFT JOIN public.scarlett_workflow_runs run
      ON run.workflow_name = task.workflow_name AND run.run_id = task.run_id
    CROSS JOIN LATERAL (SELECT CASE
        WHEN task.cancelled_at IS NOT NULL THEN 'cancelled'
        WHEN run.status = 'success' THEN 'completed'
        WHEN run.status IN ('failed', 'tripwire', 'bailed') THEN 'failed'
        WHEN run.status = 'canceled' THEN 'cancelled'
        WHEN run.run_id IS NULL OR task.start_error IS NOT NULL OR task.expires_at <= now()
            THEN 'failed'
        WHEN run.status = 'suspended' THEN 'input_required'
        ELSE 'working' END AS status) state
    WHERE task.org_id = $1 AND task.project_id = $2 AND task.server_id = $3
      AND task.expires_at + interval '1 minute' > now()
      AND ($4::text IS NULL OR state.status = $4)
      AND ($5::text IS NULL OR task.surface = $5)
      AND ($6::text IS NULL OR task.principal_key = $6)
      AND ($7::text IS NULL OR task.task_key = $7)
      AND ($10::text IS NULL OR task.client_label = $10)
      AND ($8::text IS NULL OR (task.created_at, task.task_key) < (
          SELECT seen.created_at, seen.task_key FROM public.scarlett_mcp_tasks seen
          WHERE seen.task_key = $8 AND seen.org_id = $1 AND seen.project_id = $2
            AND seen.server_id = $3))
    ORDER BY task.created_at DESC, task.task_key DESC
    LIMIT $9
"#;

pub async fn list_tasks(
    pool: &PgPool,
    project: ProjectRef<'_>,
    server_id: &str,
    filter: &TaskFilter<'_>,
) -> Result<Vec<StoredTask>, sqlx::Error> {
    sqlx::query(TASKS)
        .bind(project.org_id)
        .bind(project.project_id)
        .bind(server_id)
        .bind(filter.status)
        .bind(filter.surface)
        .bind(filter.principal_key)
        .bind(filter.task_key)
        .bind(filter.cursor)
        .bind(filter.limit)
        .bind(filter.client_label)
        .try_map(|row: PgRow| {
            Ok(StoredTask {
                task_key: row.try_get("task_key")?,
                surface: row.try_get("surface")?,
                workflow_name: row.try_get("workflow_name")?,
                run_id: row.try_get("run_id")?,
                principal_key: row.try_get("principal_key")?,
                client_label: row.try_get("client_label")?,
                status: TaskStatus::parse(row.try_get("status")?)?,
                failure: row.try_get("failure")?,
                created_at: row.try_get("created")?,
                last_updated_at: row.try_get("updated")?,
                expires_at: row.try_get("expires")?,
                ttl_ms: row.try_get("ttl_ms")?,
                age_ms: row.try_get("age_ms")?,
            })
        })
        .fetch_all(pool)
        .await
}

pub async fn insert_task(
    pool: &PgPool,
    project: ProjectRef<'_>,
    task: &NewTask<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_mcp_tasks
         WHERE org_id = $1 AND project_id = $2 AND expires_at + interval '1 minute' <= now()",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_mcp_tasks
             (task_key, org_id, project_id, server_id, surface, workflow_name, run_id,
              principal_key, client_label, expires_at, owner_id, lease_until)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + $10 * interval '1 millisecond',
                 $11, now() + $12 * interval '1 millisecond')",
    )
    .bind(task.task_key)
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(task.server_id)
    .bind(task.surface)
    .bind(task.workflow_name)
    .bind(task.run_id)
    .bind(task.principal_key)
    .bind(task.client_label)
    .bind(task.ttl_ms)
    .bind(task.owner_id)
    .bind(task.lease_ms)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_started(
    pool: &PgPool,
    project: ProjectRef<'_>,
    task_key: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_mcp_tasks SET started_at = now(), lease_until = NULL
         WHERE org_id = $1 AND project_id = $2 AND task_key = $3 AND started_at IS NULL
           AND start_error IS NULL",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(task_key)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn recover_expired(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let tasks: Vec<(String, String)> = sqlx::query_as(
        "UPDATE public.scarlett_mcp_tasks task
         SET start_error = $1, lease_until = NULL
         WHERE task.started_at IS NULL AND task.start_error IS NULL
           AND task.cancelled_at IS NULL AND task.lease_until IS NOT NULL
           AND task.lease_until <= now()
         RETURNING task.workflow_name, task.run_id",
    )
    .bind("The server that accepted this task stopped before the workflow run started; the task was not restarted")
    .fetch_all(&mut *transaction)
    .await?;
    for (workflow_name, run_id) in &tasks {
        sqlx::query(
            "UPDATE public.scarlett_workflow_runs SET status = 'failed',
                \"updatedAtZ\" = now(), \"updatedAt\" = now() AT TIME ZONE 'UTC'
             WHERE workflow_name = $1 AND run_id = $2 AND status = 'pending'",
        )
        .bind(workflow_name)
        .bind(run_id)
        .execute(&mut *transaction)
        .await?;
    }
    let failed = tasks.len() as u64;
    transaction.commit().await?;
    Ok(failed)
}

pub async fn renew_lease(
    pool: &PgPool,
    project: ProjectRef<'_>,
    task_key: &str,
    owner_id: &str,
    lease_ms: i64,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.scarlett_mcp_tasks
         SET lease_until = now() + $4 * interval '1 millisecond'
         WHERE org_id = $1 AND project_id = $2 AND task_key = $3 AND owner_id = $5
           AND started_at IS NULL AND start_error IS NULL AND cancelled_at IS NULL",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(task_key)
    .bind(lease_ms)
    .bind(owner_id)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

pub async fn record_start_error(
    pool: &PgPool,
    project: ProjectRef<'_>,
    task_key: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_mcp_tasks SET start_error = $4, lease_until = NULL
         WHERE org_id = $1 AND project_id = $2 AND task_key = $3 AND started_at IS NULL",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(task_key)
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn cancel_task(
    pool: &PgPool,
    project: ProjectRef<'_>,
    server_id: &str,
    task_key: &str,
) -> Result<Option<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "UPDATE public.scarlett_mcp_tasks task SET cancelled_at = now()
         FROM public.scarlett_workflow_runs run
         WHERE task.org_id = $1 AND task.project_id = $2 AND task.server_id = $3
           AND task.task_key = $4 AND task.cancelled_at IS NULL AND task.start_error IS NULL
           AND task.expires_at > now()
           AND run.workflow_name = task.workflow_name AND run.run_id = task.run_id
           AND run.status NOT IN ('success', 'failed', 'tripwire', 'bailed', 'canceled')
         RETURNING task.workflow_name, task.run_id",
    )
    .bind(project.org_id)
    .bind(project.project_id)
    .bind(server_id)
    .bind(task_key)
    .fetch_optional(pool)
    .await
}
