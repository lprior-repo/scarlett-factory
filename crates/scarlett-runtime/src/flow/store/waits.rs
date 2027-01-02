use sqlx::{PgPool, Postgres, Transaction};

use super::inbox::enqueue_locked;
use super::types::{ShardLease, StepKey};

pub async fn answer(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let accepted = answer_locked(&mut tx, project, key, body).await?;
    settle(tx, accepted).await
}

async fn settle(tx: Transaction<'_, Postgres>, accepted: bool) -> Result<bool, sqlx::Error> {
    if accepted {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(accepted)
}

fn answer_key(key: StepKey) -> String {
    format!("step:{}:{}:{}", key.execution, key.firing, key.attempt)
}

pub(crate) async fn matches_answer(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    body: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = $2 AND body = $3)",
    )
    .bind(key.run_id)
    .bind(answer_key(key))
    .bind(super::codec::pack(body)?)
    .fetch_one(&mut **tx)
    .await
}

pub(crate) async fn answer_locked(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: StepKey,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let dedupe = answer_key(key);
    Request {
        project,
        key,
        dedupe: &dedupe,
        body,
        lease: None,
    }
    .resolve_in(tx)
    .await
}

pub(crate) async fn deliver(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    request_id: &str,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let dedupe = format!("external:control:{}:{request_id}", key.execution);
    assert!(dedupe.starts_with("external:control:"));
    Request {
        project,
        key,
        dedupe: &dedupe,
        body,
        lease: None,
    }
    .resolve(pool)
    .await
}

pub(crate) async fn child(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    body: &str,
    lease: &ShardLease,
) -> Result<bool, sqlx::Error> {
    let dedupe = format!("step:{}:{}:{}", key.execution, key.firing, key.attempt);
    assert!(dedupe.starts_with("step:"));
    Request {
        project,
        key,
        dedupe: &dedupe,
        body,
        lease: Some(lease),
    }
    .resolve(pool)
    .await
}

struct Request<'a> {
    project: &'a str,
    key: StepKey,
    dedupe: &'a str,
    body: &'a str,
    lease: Option<&'a ShardLease>,
}

impl Request<'_> {
    async fn fence(&self, tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
        match self.lease {
            Some(lease) => super::shard::fence(tx, lease).await,
            None => Ok(true),
        }
    }

    async fn pending(&self, tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
        let key = self.key;
        let pending = sqlx::query(
            "SELECT 1 FROM flow.step AS s
             JOIN flow.run AS r USING (run_id, execution, shard)
             JOIN flow.shard h USING (shard, engine_version)
             WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
               AND r.project_id = $5 AND r.status IN ('running','waiting-budget')
               AND ($6::smallint IS NULL OR r.shard = $6)
               AND s.state = 'queued' AND s.queue = 'wait'
               AND s.claimed_by IS NULL AND s.claim_until IS NULL AND s.local_lease IS NULL
             FOR UPDATE OF s",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .bind(self.project)
        .bind(self.lease.map(|value| value.shard))
        .fetch_optional(&mut **tx)
        .await?;
        let found = pending.is_some();
        if !found {
            return Ok(false);
        }
        assert!(found);
        Ok(true)
    }

    async fn answer_step(&self, tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
        let key = self.key;
        let answered = sqlx::query(
            "UPDATE flow.step s SET state = 'done', signal = NULL
             WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
               AND s.state = 'queued' AND s.queue = 'wait'
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = s.run_id AND t.execution = s.execution
                     AND t.firing = s.firing AND t.attempt = s.attempt
                     AND t.kind IN ('timeout','cancel_grace','stall','run_stall')
                     AND t.due_at <= clock_timestamp()
               )
               AND NOT EXISTS (
                   SELECT 1 FROM flow.inbox m
                   WHERE m.run_id = s.run_id
                     AND m.dedupe_key = concat('control:', s.execution, ':', s.firing, ':', s.attempt)
               )",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .execute(&mut **tx)
        .await?;
        let affected = answered.rows_affected();
        assert!(affected <= 1);
        Ok(affected == 1)
    }

    async fn clear_timers(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
        let key = self.key;
        let _deleted = sqlx::query(
            "DELETE FROM flow.timer
             WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
               AND kind IN ('timeout','cancel_grace','stall','run_stall')",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn resolve(self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let accepted = self.resolve_in(&mut tx).await?;
        settle(tx, accepted).await
    }

    async fn resolve_in(self, tx: &mut Transaction<'_, Postgres>) -> Result<bool, sqlx::Error> {
        assert!(!self.dedupe.is_empty());
        assert!(self.dedupe.len() <= super::inbox::MAX_DEDUPE_KEY);
        if !self.fence(tx).await?
            || !self.pending(tx).await?
            || !self.answer_step(tx).await?
            || !enqueue_locked(tx, self.key.run_id, self.dedupe, self.body).await?
        {
            return Ok(false);
        }
        self.clear_timers(tx).await?;
        self.fence(tx).await
    }
}
