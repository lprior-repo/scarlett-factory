use jiff::Timestamp;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::budget::reserve_batch;

const DEADLOCK_RETRIES: u8 = 3;

const SIZE_SQL: &str = "pg_column_size(r) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.record x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.snapshot x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.inbox x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.step x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.timer x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.scope x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.rejection x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.rejection_overflow x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.run_stream x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.model_receipt x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM flow.effect_receipt x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM public.scarlett_api_runs x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM public.scarlett_api_run_alias x WHERE x.run_id = r.run_id) \
     + (SELECT coalesce(sum(pg_column_size(x)), 0) FROM public.scarlett_api_run_records x WHERE x.run_id = r.run_id)";

const PROJECT_RUNS_SQL: &str = "SELECT r.run_id, r.status, \
     (extract(epoch FROM r.created_at) * 1000000)::bigint AS created_us, \
     (extract(epoch FROM r.finished_at) * 1000000)::bigint AS finished_us, \
     m.run_id IS NULL AS orphan, m.workflow, m.labels, \
     EXISTS (SELECT 1 FROM flow.run c WHERE c.parent_run = r.run_id) \
       OR EXISTS (SELECT 1 FROM public.scarlett_api_runs c WHERE c.parent_run = r.run_id) AS has_children, \
     EXISTS (SELECT 1 FROM flow.run p WHERE p.run_id IN (r.parent_run, m.parent_run) \
             AND p.status IN ('running', 'halted')) AS parent_unfinished, \
     EXISTS (SELECT 1 FROM flow.scope ps WHERE ps.run_id IN (r.parent_run, m.parent_run) \
             AND (ps.state IN ('acquiring', 'held', 'releasing') OR ps.sandbox_ref IS NOT NULL)) AS parent_holds, \
     EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id = r.run_id AND s.state IN ('queued', 'running')) AS has_step, \
     EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id = r.run_id) AS has_timer, \
     EXISTS (SELECT 1 FROM flow.scope o WHERE o.run_id = r.run_id \
             AND (o.state IN ('acquiring', 'held', 'releasing') OR o.sandbox_ref IS NOT NULL)) AS holds_scope";

const PROJECT_RUNS_FROM: &str = "FROM flow.run r \
     LEFT JOIN public.scarlett_api_runs m ON m.run_id = r.run_id \
     WHERE r.project_id = $2 AND ($3::uuid IS NULL OR r.run_id = $3) \
       AND (m.run_id IS NULL OR (m.org = $1 AND m.project_id = r.project_id))";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredStatus {
    Submitted,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Halted,
}

impl StoredStatus {
    fn parse(value: &str) -> Result<Self, sqlx::Error> {
        match value {
            "running" => Ok(Self::Running),
            "success" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "halted" => Ok(Self::Halted),
            _ => Err(sqlx::Error::Protocol("unknown stored run status".into())),
        }
    }

    fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRun {
    id: Uuid,
    status: StoredStatus,
    created_at: Timestamp,
    finished_at: Option<Timestamp>,
    size_bytes: u64,
    orphan: bool,
    workflow: Option<String>,
    labels: Map<String, Value>,
    has_children: bool,
    parent_unfinished: bool,
    parent_holds_scope: bool,
    has_step: bool,
    has_timer: bool,
    holds_scope: bool,
}

impl ProjectRun {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn status(&self) -> StoredStatus {
        self.status
    }

    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    pub fn finished_at(&self) -> Option<Timestamp> {
        self.finished_at
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub fn is_orphan(&self) -> bool {
        self.orphan
    }

    pub fn workflow(&self) -> Option<&str> {
        self.workflow.as_deref()
    }

    pub fn labels(&self) -> &Map<String, Value> {
        &self.labels
    }

    pub fn has_children(&self) -> bool {
        self.has_children
    }

    pub fn parent_unfinished(&self) -> bool {
        self.parent_unfinished
    }

    pub fn parent_holds_scope(&self) -> bool {
        self.parent_holds_scope
    }

    pub fn has_step(&self) -> bool {
        self.has_step
    }

    pub fn has_timer(&self) -> bool {
        self.has_timer
    }

    pub fn holds_scope(&self) -> bool {
        self.holds_scope
    }

    pub fn may_be_deleted(&self) -> bool {
        self.status.is_finished()
            && !self.has_children
            && !self.parent_unfinished
            && !self.parent_holds_scope
            && !self.has_step
            && !self.has_timer
            && !self.holds_scope
    }

    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let finished: Option<i64> = row.try_get("finished_us")?;
        let labels: Option<Value> = row.try_get("labels")?;
        let size: i64 = row.try_get("size_bytes")?;
        Ok(Self {
            id: row.try_get("run_id")?,
            status: StoredStatus::parse(row.try_get("status")?)?,
            created_at: timestamp(row.try_get("created_us")?)?,
            finished_at: finished.map(timestamp).transpose()?,
            size_bytes: size.max(0).unsigned_abs(),
            orphan: row.try_get("orphan")?,
            workflow: row.try_get("workflow")?,
            labels: match labels {
                Some(Value::Object(labels)) => labels,
                _ => Map::new(),
            },
            has_children: row.try_get("has_children")?,
            parent_unfinished: row.try_get("parent_unfinished")?,
            parent_holds_scope: row.try_get("parent_holds")?,
            has_step: row.try_get("has_step")?,
            has_timer: row.try_get("has_timer")?,
            holds_scope: row.try_get("holds_scope")?,
        })
    }

    fn submitted(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("run_id")?,
            status: StoredStatus::Submitted,
            created_at: timestamp(row.try_get("created_us")?)?,
            finished_at: None,
            size_bytes: 0,
            orphan: false,
            workflow: row.try_get("workflow")?,
            labels: match row.try_get::<Option<Value>, _>("labels")? {
                Some(Value::Object(labels)) => labels,
                _ => Map::new(),
            },
            has_children: false,
            parent_unfinished: true,
            parent_holds_scope: true,
            has_step: false,
            has_timer: false,
            holds_scope: false,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunCounts {
    pub total: i64,
    pub running: i64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HostUsage {
    pub database_bytes: i64,
    pub finished_run_bytes: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pruned {
    Removed,
    Protected,
    Absent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrunedRun {
    pub run_id: Uuid,
    pub outcome: Pruned,
    pub size_bytes: u64,
}

fn timestamp(micros: i64) -> Result<Timestamp, sqlx::Error> {
    Timestamp::from_microsecond(micros).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

pub async fn project_runs(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Vec<ProjectRun>, sqlx::Error> {
    let stored = sqlx::query(&format!(
        "{PROJECT_RUNS_SQL}, ({SIZE_SQL})::bigint AS size_bytes {PROJECT_RUNS_FROM}"
    ))
    .bind(org)
    .bind(project)
    .bind(None::<Uuid>)
    .fetch_all(pool)
    .await?;
    let submitted = sqlx::query(
        "SELECT m.run_id, m.workflow, m.labels, \
         (extract(epoch FROM m.created_at) * 1000000)::bigint AS created_us \
         FROM public.scarlett_api_runs m WHERE m.org = $1 AND m.project_id = $2 \
         AND NOT EXISTS (SELECT 1 FROM flow.run r WHERE r.run_id = m.run_id)",
    )
    .bind(org)
    .bind(project)
    .fetch_all(pool)
    .await?;
    stored
        .iter()
        .map(ProjectRun::from_row)
        .chain(submitted.iter().map(ProjectRun::submitted))
        .collect()
}

pub async fn project_run_counts(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<RunCounts, sqlx::Error> {
    let row = sqlx::query(
        "SELECT count(*) AS total, count(*) FILTER (WHERE r.status = 'running') AS running \
         FROM (SELECT run_id, status FROM flow.run WHERE project_id = $2) r \
         FULL JOIN (SELECT run_id FROM public.scarlett_api_runs \
                    WHERE org = $1 AND project_id = $2) m USING (run_id)",
    )
    .bind(org)
    .bind(project)
    .fetch_one(pool)
    .await?;
    Ok(RunCounts {
        total: row.try_get("total")?,
        running: row.try_get("running")?,
    })
}

pub async fn host_usage(pool: &PgPool) -> Result<HostUsage, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT pg_database_size(current_database()) AS database_bytes, \
         (SELECT coalesce(sum({SIZE_SQL}), 0)::bigint FROM flow.run r \
          WHERE r.status <> 'running') AS finished_run_bytes"
    ))
    .fetch_one(pool)
    .await?;
    Ok(HostUsage {
        database_bytes: row.try_get("database_bytes")?,
        finished_run_bytes: row.try_get("finished_run_bytes")?,
    })
}

pub async fn prune_run(
    pool: &PgPool,
    org: &str,
    project: &str,
    run: Uuid,
) -> Result<Pruned, sqlx::Error> {
    prune_runs(pool, org, project, &[run])
        .await?
        .into_iter()
        .next()
        .map(|pruned| pruned.outcome)
        .ok_or_else(|| sqlx::Error::Protocol("prune result missing".into()))
}

pub async fn prune_runs(
    pool: &PgPool,
    org: &str,
    project: &str,
    runs: &[Uuid],
) -> Result<Vec<PrunedRun>, sqlx::Error> {
    for _ in 0..DEADLOCK_RETRIES {
        match prune_once(pool, org, project, runs).await? {
            Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("40P01") => {}
            result => return result,
        }
    }
    prune_once(pool, org, project, runs).await?
}

async fn prune_once(
    pool: &PgPool,
    org: &str,
    project: &str,
    runs: &[Uuid],
) -> Result<Result<Vec<PrunedRun>, sqlx::Error>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let result = async {
        let mut pruned = Vec::with_capacity(runs.len());
        for run in runs {
            pruned.push(prune_in_tx(&mut tx, org, project, *run).await?);
        }
        Ok::<Vec<PrunedRun>, sqlx::Error>(pruned)
    }
    .await;
    match result {
        Ok(pruned) => {
            tx.commit().await?;
            Ok(Ok(pruned))
        }
        Err(error) => Ok(Err(error)),
    }
}

async fn prune_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org: &str,
    project: &str,
    run: Uuid,
) -> Result<PrunedRun, sqlx::Error> {
    lock_parents_and_run(tx, org, project, run).await?;
    let row = sqlx::query(&format!(
        "{PROJECT_RUNS_SQL}, ({SIZE_SQL})::bigint AS size_bytes {PROJECT_RUNS_FROM}"
    ))
    .bind(org)
    .bind(project)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(PrunedRun {
            run_id: run,
            outcome: Pruned::Absent,
            size_bytes: 0,
        });
    };
    let stored = ProjectRun::from_row(&row)?;
    if !stored.may_be_deleted() {
        return Ok(PrunedRun {
            run_id: run,
            outcome: Pruned::Protected,
            size_bytes: 0,
        });
    }
    let reserved: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.record WHERE run_id = $1 AND reserved_microusd > 0)",
    )
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    if reserved && !reserve_batch(tx, &[run], &[0], &[run]).await? {
        return Ok(PrunedRun {
            run_id: run,
            outcome: Pruned::Protected,
            size_bytes: 0,
        });
    }
    sqlx::query("DELETE FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(project)
        .bind(run)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "DELETE FROM public.scarlett_api_runs WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(org)
    .bind(project)
    .bind(run)
    .execute(&mut **tx)
    .await?;
    Ok(PrunedRun {
        run_id: run,
        outcome: Pruned::Removed,
        size_bytes: stored.size_bytes(),
    })
}

async fn lock_parents_and_run(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    run: Uuid,
) -> Result<(), sqlx::Error> {
    let linked: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT parent_run FROM public.scarlett_api_runs \
         WHERE org = $1 AND project_id = $2 AND run_id = $3 FOR UPDATE",
    )
    .bind(org)
    .bind(project)
    .bind(run)
    .fetch_optional(&mut *connection)
    .await?;
    let engine: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT parent_run FROM flow.run WHERE project_id = $1 AND run_id = $2")
            .bind(project)
            .bind(run)
            .fetch_optional(&mut *connection)
            .await?;
    let parents = [linked.flatten(), engine.flatten()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    for statement in [
        "SELECT 1 FROM flow.run WHERE run_id = ANY($1) ORDER BY run_id FOR UPDATE",
        "SELECT 1 FROM flow.scope WHERE run_id = ANY($1) \
         ORDER BY run_id, execution, scope, instance FOR UPDATE",
    ] {
        sqlx::query(statement)
            .bind(&parents)
            .execute(&mut *connection)
            .await?;
    }
    for statement in [
        "SELECT 1 FROM flow.step WHERE run_id = $1 ORDER BY execution, firing, attempt FOR UPDATE",
        "SELECT 1 FROM flow.run WHERE run_id = $1 FOR UPDATE",
        "SELECT 1 FROM flow.scope WHERE run_id = $1 ORDER BY execution, scope, instance FOR UPDATE",
    ] {
        sqlx::query(statement)
            .bind(run)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}
