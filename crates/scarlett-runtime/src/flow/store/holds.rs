use sqlx::{PgPool, Postgres, Transaction};
use std::collections::BTreeSet;
use uuid::Uuid;

use super::codec::pack;

const MAX_TREE_PASSES: usize = 16;
const INHERITED: &str = "ancestor";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    Submitted,
    Approval,
    Paused,
}

impl Reason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Approval => "approval",
            Self::Paused => "paused",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "submitted" => Some(Self::Submitted),
            "approval" => Some(Self::Approval),
            "paused" => Some(Self::Paused),
            _ => None,
        }
    }
}

pub(crate) async fn held(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.hold WHERE run_id = $1)")
        .bind(run)
        .fetch_one(&mut **tx)
        .await
}

pub(crate) async fn placed(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    reason: Reason,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.hold WHERE run_id = $1 AND reason = $2)")
        .bind(run)
        .bind(reason.as_str())
        .fetch_one(&mut **tx)
        .await
}

pub(crate) async fn among(pool: &PgPool, runs: &[Uuid]) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    if runs.is_empty() {
        return Ok(BTreeSet::new());
    }
    sqlx::query_scalar::<_, Uuid>("SELECT run_id FROM flow.hold WHERE run_id = ANY($1)")
        .bind(runs)
        .fetch_all(pool)
        .await
        .map(|rows| rows.into_iter().collect())
}

async fn descendants(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH RECURSIVE tree AS (
             SELECT run_id, project_id FROM flow.run WHERE run_id = $1
             UNION
             SELECT c.run_id, c.project_id FROM tree t
             JOIN flow.run c ON c.parent_run = t.run_id AND c.project_id = t.project_id
             WHERE c.status IN ('running','waiting-budget')
         )
         SELECT run_id FROM tree WHERE run_id <> $1 ORDER BY run_id",
    )
    .bind(run)
    .fetch_all(&mut **tx)
    .await
}

async fn lock_descendants(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut locked = BTreeSet::new();
    for _ in 0..MAX_TREE_PASSES {
        let found = descendants(tx, run).await?;
        let fresh: Vec<Uuid> = found
            .iter()
            .filter(|id| !locked.contains(*id))
            .copied()
            .collect();
        if fresh.is_empty() {
            return Ok(found);
        }
        let live: Vec<Uuid> = sqlx::query_scalar(
            "SELECT run_id FROM flow.run WHERE run_id = ANY($1) ORDER BY run_id FOR NO KEY UPDATE",
        )
        .bind(&fresh)
        .fetch_all(&mut **tx)
        .await?;
        locked.extend(live);
    }
    Err(sqlx::Error::Protocol("workflow tree did not settle".into()))
}

pub(crate) async fn place(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    reason: Reason,
) -> Result<bool, sqlx::Error> {
    let placed = insert(tx, &[run], reason.as_str()).await? == 1;
    if placed {
        let below = lock_descendants(tx, run).await?;
        insert(tx, &below, INHERITED).await?;
    }
    Ok(placed)
}

async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    runs: &[Uuid],
    reason: &str,
) -> Result<u64, sqlx::Error> {
    if runs.is_empty() {
        return Ok(0);
    }
    sqlx::query(
        "INSERT INTO flow.hold (run_id, reason, since)
         SELECT r.run_id, $2, COALESCE((SELECT min(h.since) FROM flow.hold h WHERE h.run_id = r.run_id),
                                       clock_timestamp())
         FROM flow.run r WHERE r.run_id = ANY($1) AND r.status IN ('running','waiting-budget')
         ON CONFLICT (run_id, reason) DO NOTHING",
    )
    .bind(runs)
    .bind(reason)
    .execute(&mut **tx)
    .await
    .map(|done| done.rows_affected())
}

pub(crate) async fn release(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    reason: Reason,
) -> Result<bool, sqlx::Error> {
    if !lift(tx, run, reason.as_str()).await? {
        return Ok(false);
    }
    let below = lock_descendants(tx, run).await?;
    for _ in 0..=below.len() {
        let free: Vec<Uuid> = sqlx::query_scalar(
            "SELECT h.run_id FROM flow.hold h JOIN flow.run c ON c.run_id = h.run_id
             WHERE h.run_id = ANY($1) AND h.reason = $2
               AND NOT EXISTS (SELECT 1 FROM flow.hold p WHERE p.run_id = c.parent_run)
             ORDER BY h.run_id",
        )
        .bind(&below)
        .bind(INHERITED)
        .fetch_all(&mut **tx)
        .await?;
        if free.is_empty() {
            return Ok(true);
        }
        for child in free {
            lift(tx, child, INHERITED).await?;
        }
    }
    Ok(true)
}

async fn lift(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    reason: &str,
) -> Result<bool, sqlx::Error> {
    let removed = sqlx::query(
        "WITH gone AS (
             DELETE FROM flow.hold WHERE run_id = $1 AND reason = $2 RETURNING run_id, since
         ), shifted AS (
             UPDATE flow.timer t
             SET due_at = t.due_at + (clock_timestamp() - greatest(s.created_at, g.since))
             FROM gone g JOIN flow.step s ON s.run_id = g.run_id
             WHERE NOT EXISTS (SELECT 1 FROM flow.hold h WHERE h.run_id = g.run_id AND h.reason <> $2)
               AND s.state = 'queued' AND s.queue <> 'wait'
               AND t.run_id = s.run_id AND t.execution = s.execution
               AND t.firing = s.firing AND t.attempt = s.attempt
               AND t.kind = 'timeout' AND t.due_at > g.since
         )
         SELECT 1 FROM gone",
    )
    .bind(run)
    .bind(reason)
    .fetch_optional(&mut **tx)
    .await?
    .is_some();
    if removed && !held(tx, run).await? {
        let key = format!("external:release:{}", Uuid::new_v4());
        super::inbox::enqueue_locked(tx, run, &key, "{}").await?;
    }
    Ok(removed)
}

pub(crate) async fn discard(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<bool, sqlx::Error> {
    finish(tx, run, None, "cancelled", "null").await
}

pub(crate) async fn finish(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    parent: Option<Option<Uuid>>,
    status: &str,
    result: &str,
) -> Result<bool, sqlx::Error> {
    let changed = match parent {
        None => {
            sqlx::query(
                "UPDATE flow.run SET status = $2, result = $3, finished_at = clock_timestamp()
                 WHERE run_id = $1 AND status IN ('running','waiting-budget') AND execution = 0 AND next_seq = 0
                   AND parent_run IS NULL",
            )
            .bind(run)
            .bind(status)
            .bind(pack(result)?)
            .execute(&mut **tx)
            .await?
        }
        Some(parent) => {
            sqlx::query(
                "UPDATE flow.run SET status = $2, result = $3, finished_at = clock_timestamp()
                 WHERE run_id = $1 AND status IN ('running','waiting-budget') AND execution = 0 AND next_seq = 0
                   AND parent_run IS NOT DISTINCT FROM $4",
            )
            .bind(run)
            .bind(status)
            .bind(pack(result)?)
            .bind(parent)
            .execute(&mut **tx)
            .await?
        }
    }
    .rows_affected()
        == 1;
    if changed {
        for statement in [
            "DELETE FROM flow.hold WHERE run_id = $1",
            "DELETE FROM flow.run_control WHERE run_id = $1",
            "UPDATE flow.inbox SET applied_at = clock_timestamp()
             WHERE run_id = $1 AND applied_at IS NULL",
        ] {
            sqlx::query(statement).bind(run).execute(&mut **tx).await?;
        }
    }
    Ok(changed)
}
