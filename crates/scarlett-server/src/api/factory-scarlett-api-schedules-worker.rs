#![forbid(unsafe_code)]

use std::{sync::Arc, time::Duration};

use chrono::Utc;
use sqlx::{
    PgConnection, PgPool,
    postgres::{PgDatabaseError, PgSeverity, PgTransaction},
};
use tokio::sync::{Notify, watch};
use uuid::Uuid;

use super::{ScheduleRow, schedule_agent, schedule_cron, schedule_run};
use crate::units::ProjectReads;
use crate::units::factory_route_dispatch_supervisor::{self, PumpOutcome};

const PUMP_DEADLINE: Duration = Duration::from_secs(5);
const FINALIZE_DEADLINE: Duration = Duration::from_secs(1);
const DUE_DRAIN_BUDGET: Duration = Duration::from_secs(7);
pub(crate) const SCHEDULE_DRAIN_BUDGET: Duration = schedule_agent::DRAIN_BUDGET;
const CROSS_PROCESS_RECHECK: Duration = Duration::from_secs(5);
// PG-side containment must fire before the client-side pump deadline so a blocked
// statement fails as a typed database error, the transaction rolls back explicitly,
// and the pooled connection never carries a stale open transaction into the next
// attempt. statement_timeout contains COMMIT server-side too; the tokio deadlines
// stay as backstops for non-statement gaps and lost acknowledgements.
const PUMP_PG_DEADLINE_SQL: &str =
    "SELECT set_config('lock_timeout', '4s', true), set_config('statement_timeout', '4s', true)";
macro_rules! due_sql {
    ($head:literal, $tail:literal) => {
        concat!(
            $head,
            " AND (org_id IS NULL OR project_id IS NULL)",
            " AND ((target->>'type' = 'workflow' AND id <> '__scarlett_notification_dispatch'\n",
            "    AND target->>'workflowId' IS DISTINCT FROM '__scarlett_notification_dispatcher')\n",
            " OR (target->>'type' = 'agent' AND target ? 'nativeScheduleCaller')) ",
            $tail
        )
    };
}

#[derive(Clone, Default)]
pub(crate) struct ScheduleWake {
    due: Arc<Notify>,
    agent: Arc<Notify>,
    #[cfg(test)]
    pub(super) endpoint:
        Option<super::super::factory_scarlett_api_agent_generate::ProviderEndpointOverride>,
}

impl ScheduleWake {
    pub(super) fn notify(&self) {
        self.due.notify_one();
        self.agent.notify_one();
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TickError {
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error("schedule tick exceeded its work deadline")]
    Deadline,
    #[error("schedule COMMIT rejected by the database; nothing applied ({0})")]
    CommitRejected(sqlx::Error),
    #[error("schedule COMMIT outcome indeterminate: {reason}")]
    CommitIndeterminate { reason: String },
}

#[tracing::instrument(skip_all)]
pub(crate) async fn run(
    projects: ProjectReads,
    shutdown: watch::Receiver<bool>,
    wake: ScheduleWake,
) -> u64 {
    let agents = schedule_agent::run(
        projects.clone(),
        shutdown.clone(),
        wake.agent.clone(),
        #[cfg(test)]
        wake.endpoint,
    );
    let (due, agents) = tokio::join!(
        run_due(projects.pool.clone(), shutdown, wake.agent, wake.due),
        agents
    );
    due.saturating_add(agents)
}

async fn run_due(
    pool: PgPool,
    shutdown: watch::Receiver<bool>,
    agent: Arc<Notify>,
    due: Arc<Notify>,
) -> u64 {
    factory_route_dispatch_supervisor::run_owned(due, shutdown, move || {
        let pool = pool.clone();
        let agent = agent.clone();
        async move { attempt(&pool, &agent).await }
    })
    .await
}

async fn attempt(pool: &PgPool, agent: &Notify) -> Result<PumpOutcome, TickError> {
    let deadline = tokio::time::Instant::now() + DUE_DRAIN_BUDGET - FINALIZE_DEADLINE;
    let cutoff = Utc::now().timestamp_millis();
    if tick(pool, cutoff).await? {
        agent.notify_one();
        return Ok(PumpOutcome::Settled);
    }
    let next = tokio::time::timeout_at(deadline, earliest_due(pool))
        .await
        .map_err(|_| TickError::Deadline)??;
    let now = Utc::now().timestamp_millis();
    let delay = next
        .map(|next| next.saturating_sub(now).max(0).unsigned_abs())
        .map(Duration::from_millis)
        .map_or(CROSS_PROCESS_RECHECK, |next| {
            next.min(CROSS_PROCESS_RECHECK)
        });
    Ok(PumpOutcome::Idle(Some(delay)))
}

#[tracing::instrument(skip(pool))]
pub(super) async fn tick(pool: &PgPool, cutoff: i64) -> Result<bool, TickError> {
    let deadline = tokio::time::Instant::now() + PUMP_DEADLINE;
    let begin = pool.begin_with(schedule_agent::BEGIN_READ_COMMITTED);
    let mut transaction = tokio::time::timeout_at(deadline, begin)
        .await
        .map_err(|_| TickError::Deadline)??;
    let result = tokio::time::timeout_at(deadline, async {
        bound_transaction(&mut transaction).await?;
        settle_one(&mut transaction, cutoff).await
    })
    .await;
    match result {
        Ok(Ok(true)) => commit_settlement(transaction).await,
        Ok(Ok(false)) => {
            rollback(transaction).await?;
            Ok(false)
        }
        Ok(Err(error)) => {
            rollback_or_warn(transaction).await;
            Err(TickError::Store(error))
        }
        Err(_) => {
            rollback_or_warn(transaction).await;
            Err(TickError::Deadline)
        }
    }
}

async fn commit_settlement(
    transaction: sqlx::postgres::PgTransaction<'_>,
) -> Result<bool, TickError> {
    // The trigger/snapshot and cursor commit atomically. If the acknowledgement
    // is lost, the next tick arbitrates via the row lock and the committed cursor.
    // A separate reader cannot tell whether an in-flight COMMIT will still land.
    match tokio::time::timeout(FINALIZE_DEADLINE, transaction.commit()).await {
        Ok(Ok(())) => Ok(true),
        Ok(Err(error)) if commit_rejected(&error) => Err(TickError::CommitRejected(error)),
        Ok(Err(error)) => Err(TickError::CommitIndeterminate {
            reason: error.to_string(),
        }),
        Err(error) => Err(TickError::CommitIndeterminate {
            reason: error.to_string(),
        }),
    }
}

fn commit_rejected(error: &sqlx::Error) -> bool {
    let sqlx::Error::Database(error) = error else {
        return false;
    };
    error
        .try_downcast_ref::<PgDatabaseError>()
        .is_some_and(|error| {
            error.severity() == PgSeverity::Error
                && !error.code().starts_with("08")
                && !matches!(error.code(), "40003")
        })
}

#[tracing::instrument(skip(pool))]
async fn earliest_due(pool: &PgPool) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar::<_, i64>(due_sql!(
        "SELECT next_fire_at FROM public.scarlett_schedules WHERE status = 'active'",
        "ORDER BY next_fire_at LIMIT 1"
    ))
    .fetch_optional(pool)
    .await
}

#[tracing::instrument(skip(conn))]
async fn bound_transaction(conn: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(PUMP_PG_DEADLINE_SQL).execute(conn).await?;
    Ok(())
}

async fn rollback(transaction: sqlx::postgres::PgTransaction<'_>) -> Result<(), TickError> {
    tokio::time::timeout(FINALIZE_DEADLINE, transaction.rollback())
        .await
        .map_err(|_| TickError::Deadline)??;
    Ok(())
}

async fn rollback_or_warn(transaction: sqlx::postgres::PgTransaction<'_>) {
    if let Err(error) = rollback(transaction).await {
        tracing::warn!(%error, "Schedule pump rollback did not complete");
    }
}

#[tracing::instrument(skip(conn))]
async fn settle_one(conn: &mut PgTransaction<'_>, cutoff: i64) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_as::<_, ScheduleRow>(due_sql!(
        "SELECT * FROM public.scarlett_schedules WHERE status = 'active' AND next_fire_at <= $1",
        r#"ORDER BY next_fire_at, id COLLATE "C" LIMIT 1 FOR UPDATE SKIP LOCKED"#
    ))
    .bind(cutoff)
    .fetch_optional(&mut **conn)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    if row.end_at.is_some_and(|end| row.next_fire_at > end) {
        update_cursor(conn, &row, Cursor::Expired, cutoff).await?;
        return Ok(true);
    }
    let next = next_slot(&row, cutoff);
    // The row lock and atomic cursor commit fence each occurrence. A new ID also
    // keeps historical runs addressable after a schedule is deleted and recreated.
    let run_id = format!("sched_{}", Uuid::new_v4());
    let saved = if schedule_agent::is_native(&row) {
        match schedule_agent::enqueue(conn, &row, &run_id, row.next_fire_at, "schedule-fire")
            .await?
        {
            Ok(()) => Some(run_id),
            Err(rejection) => {
                schedule_run::record_agent_failure(conn, &row, &run_id, rejection.message())
                    .await?;
                None
            }
        }
    } else {
        schedule_run::settle_workflow(conn, &row, &run_id, row.next_fire_at, "schedule-fire")
            .await?
    };
    let paused: bool =
        sqlx::query_scalar("SELECT status = 'paused' FROM public.scarlett_schedules WHERE id = $1")
            .bind(&row.id)
            .fetch_one(&mut **conn)
            .await?;
    if paused {
        return Ok(true);
    }
    update_cursor(
        conn,
        &row,
        Cursor::Consumed {
            next,
            run_id: saved.as_deref(),
        },
        cutoff,
    )
    .await?;
    Ok(true)
}

fn next_slot(row: &ScheduleRow, cutoff: i64) -> Option<i64> {
    if row.run_at.is_some() {
        return None;
    }
    match schedule_cron::next_fire_at(&row.cron, row.timezone.as_deref(), cutoff) {
        Ok(next) => next.filter(|next| row.end_at.is_none_or(|end| *next <= end)),
        Err(error) => {
            tracing::warn!(schedule_id = %row.id, %error, "Invalid stored recurrence; completing after this occurrence");
            None
        }
    }
}

enum Cursor<'a> {
    Expired,
    Consumed {
        next: Option<i64>,
        run_id: Option<&'a str>,
    },
}

async fn update_cursor(
    conn: &mut PgConnection,
    row: &ScheduleRow,
    cursor: Cursor<'_>,
    cutoff: i64,
) -> Result<(), sqlx::Error> {
    let (status, next_fire_at, last_fire_at, last_run_id) = match cursor {
        Cursor::Expired => (
            "completed",
            row.next_fire_at,
            row.last_fire_at,
            row.last_run_id.as_deref(),
        ),
        Cursor::Consumed { next, run_id } => (
            if next.is_some() {
                "active"
            } else {
                "completed"
            },
            next.map_or(row.next_fire_at, |fire_at| fire_at),
            Some(row.next_fire_at),
            run_id.or(row.last_run_id.as_deref()),
        ),
    };
    sqlx::query(
        "UPDATE public.scarlett_schedules SET status=$1, next_fire_at=$2, last_fire_at=$3, last_run_id=$4, updated_at=$5 WHERE id=$6 AND (org_id IS NULL OR project_id IS NULL)",
    )
    .bind(status)
    .bind(next_fire_at)
    .bind(last_fire_at)
    .bind(last_run_id)
    .bind(cutoff)
    .bind(&row.id)
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "factory-scarlett-api-schedules-worker-tests.rs"]
mod tests;
