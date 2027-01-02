use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use scarlett_runtime::pg::memory_api::MemoryScope;

#[derive(Clone, Debug)]
pub(crate) struct NewWork<'a> {
    pub scope: &'a MemoryScope,
    pub run_id: &'a str,
    pub agent_id: &'a str,
    pub owner: &'a str,
    pub resource_id: &'a str,
    pub thread_id: &'a str,
    pub signal_id: &'a str,
    pub signal: &'a Value,
    pub input: &'a Value,
    pub expose_signal: bool,
    pub attempt_id: Uuid,
    pub lease_seconds: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct Work {
    pub scope: MemoryScope,
    pub run_id: String,
    pub agent_id: String,
    pub owner: String,
    pub resource_id: String,
    pub thread_id: String,
    pub signal_id: String,
    pub signal: Value,
    pub input: Value,
    pub expose_signal: bool,
    pub attempts: i32,
    pub attempt_id: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settlement {
    Done,
    Retry {
        backoff_seconds: i64,
        exhausted: bool,
    },
}

const CLAIM_LOCK: i64 = 7_214_013_108;
const JOURNAL_WORKFLOWS: [&str; 2] = ["native-agent-stream", "native-agent-generate-approval"];

pub(crate) async fn insert(pool: &PgPool, work: &NewWork<'_>) -> Result<bool, sqlx::Error> {
    let inserted = sqlx::query(
        r#"INSERT INTO public.scarlett_agent_queue
        (org_id,project_id,run_id,agent_id,owner,resource_id,thread_id,signal_id,signal,input,
         expose_signal,status,attempts,attempt_id,lease_until,next_attempt_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'running',1,$12,
                now() + make_interval(secs => $13),now())
        ON CONFLICT (org_id,project_id,run_id) DO NOTHING"#,
    )
    .bind(work.scope.org_id())
    .bind(work.scope.project_id())
    .bind(work.run_id)
    .bind(work.agent_id)
    .bind(work.owner)
    .bind(work.resource_id)
    .bind(work.thread_id)
    .bind(work.signal_id)
    .bind(work.signal)
    .bind(work.input)
    .bind(work.expose_signal)
    .bind(work.attempt_id)
    .bind(work.lease_seconds)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(inserted == 1)
}

pub(crate) async fn release_unused_journal(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_snapshot \
         WHERE workflow_name=ANY($1) AND run_id=$2 \
           AND snapshot->>'orgId'=$3 AND snapshot->>'projectId'=$4 \
           AND COALESCE((snapshot->>'count')::int,0)=0 \
           AND snapshot->>'memoryCommitted' IS DISTINCT FROM 'true' \
           AND snapshot->>'status' IN ('running','aborted')",
    )
    .bind(&JOURNAL_WORKFLOWS[..])
    .bind(run_id)
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn activate(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
    attempt_id: Uuid,
    lease_seconds: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE public.scarlett_agent_queue SET updated_at=clock_timestamp(), \
         lease_until=clock_timestamp()+make_interval(secs => $5::bigint) \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND attempt_id=$4 \
           AND status='running' AND lease_until>clock_timestamp()",
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(run_id)
    .bind(attempt_id)
    .bind(lease_seconds)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub(super) async fn terminal_status(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot \
         WHERE workflow_name='native-agent-stream' AND run_id=$1 \
           AND snapshot->>'orgId'=$2 AND snapshot->>'projectId'=$3",
    )
    .bind(run_id)
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .fetch_optional(pool)
    .await
}

pub(crate) async fn journal_present(
    pool: &PgPool,
    scope: &MemoryScope,
    owner: &str,
    resource_id: &str,
    run_id: &str,
) -> Result<Option<(bool, bool)>, sqlx::Error> {
    let (rows, settled, memory): (i64, Option<bool>, Option<bool>) = sqlx::query_as(
        r#"SELECT count(*)::bigint, bool_and(settled), bool_or(memory) FROM (
             SELECT COALESCE(snapshot->>'status'='success',false) AS settled,
                    COALESCE(snapshot->>'memoryCommitted'='true',false) AS memory
             FROM public.scarlett_workflow_snapshot
             WHERE run_id=$1
               AND snapshot->>'orgId'=$2 AND snapshot->>'projectId'=$3 AND (
               workflow_name='native-agent-stream'
               OR (workflow_name='native-agent-generate-approval'
                AND snapshot->>'owner'=$4 AND "resourceId"=$5)
             )
           ) present"#,
    )
    .bind(run_id)
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(owner)
    .bind(resource_id)
    .fetch_one(pool)
    .await?;
    Ok((rows > 0).then(|| (settled.unwrap_or(false), memory.unwrap_or(false))))
}

pub(crate) async fn rename(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
    attempt_id: Uuid,
    next_run_id: &str,
) -> Result<bool, sqlx::Error> {
    let renamed = sqlx::query(
        "UPDATE public.scarlett_agent_queue SET run_id=$5,updated_at=now() \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND attempt_id=$4 AND status='running'",
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(run_id)
    .bind(attempt_id)
    .bind(next_run_id)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(renamed == 1)
}

pub(crate) async fn remove(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
    attempt_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.scarlett_agent_queue \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND attempt_id=$4",
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(run_id)
    .bind(attempt_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn settle(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
    attempt_id: Uuid,
    settlement: Settlement,
) -> Result<bool, sqlx::Error> {
    let (status, backoff) = match settlement {
        Settlement::Done => ("done", 0),
        Settlement::Retry {
            backoff_seconds,
            exhausted,
        } => (
            if exhausted { "failed" } else { "pending" },
            backoff_seconds,
        ),
    };
    let settled = sqlx::query(
        r#"UPDATE public.scarlett_agent_queue
        SET status=$5,next_attempt_at=now() + make_interval(secs => $6),
            lease_until=NULL,updated_at=now()
        WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND attempt_id=$4 AND status='running'"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(run_id)
    .bind(attempt_id)
    .bind(status)
    .bind(backoff)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(settled == 1)
}

pub(crate) async fn claim(
    pool: &PgPool,
    limit: i64,
    lease_seconds: i64,
) -> Result<Vec<Work>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let rows = claim_in(&mut transaction, limit, lease_seconds).await?;
    transaction.commit().await?;
    Ok(rows)
}

async fn claim_in(
    transaction: &mut Transaction<'_, Postgres>,
    limit: i64,
    lease_seconds: i64,
) -> Result<Vec<Work>, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(CLAIM_LOCK)
        .execute(&mut **transaction)
        .await?;
    let claimed = sqlx::query_as::<
        _,
        (
            String,
            Uuid,
            String,
            String,
            String,
            String,
            String,
            String,
            Value,
            Value,
            bool,
            i32,
            Uuid,
        ),
    >(
        r#"WITH due AS (
            SELECT c.org_id,c.project_id,c.run_id
            FROM public.scarlett_agent_queue c
            WHERE (c.status='pending' AND c.next_attempt_at<=now()
                   OR c.status='running' AND c.lease_until<now())
              AND NOT EXISTS (
                    SELECT 1 FROM public.scarlett_agent_queue r
                    WHERE r.org_id=c.org_id AND r.project_id=c.project_id
                      AND r.agent_id=c.agent_id AND r.resource_id=c.resource_id
                      AND r.thread_id=c.thread_id AND r.status='running'
                      AND r.lease_until>=now() AND r.run_id<>c.run_id)
            ORDER BY c.created_at
            FOR UPDATE OF c SKIP LOCKED
            LIMIT $1
        )
        UPDATE public.scarlett_agent_queue q
        SET status='running',attempts=q.attempts+1,attempt_id=gen_random_uuid(),
            lease_until=now() + make_interval(secs => $2),updated_at=now()
        FROM due
        WHERE q.org_id=due.org_id AND q.project_id=due.project_id AND q.run_id=due.run_id
        RETURNING q.org_id,q.project_id,q.run_id,q.agent_id,q.owner,q.resource_id,q.thread_id,
                  q.signal_id,q.signal,q.input,q.expose_signal,q.attempts,q.attempt_id"#,
    )
    .bind(limit)
    .bind(lease_seconds)
    .fetch_all(&mut **transaction)
    .await?;
    Ok(claimed
        .into_iter()
        .map(
            |(
                org_id,
                project_id,
                run_id,
                agent_id,
                owner,
                resource_id,
                thread_id,
                signal_id,
                signal,
                input,
                expose_signal,
                attempts,
                attempt_id,
            )| {
                Work {
                    scope: MemoryScope::new(org_id, project_id),
                    run_id,
                    agent_id,
                    owner,
                    resource_id,
                    thread_id,
                    signal_id,
                    signal,
                    input,
                    expose_signal,
                    attempts,
                    attempt_id,
                }
            },
        )
        .collect())
}

#[cfg(test)]
pub(crate) async fn expire(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_agent_queue SET lease_until=now()-interval '1 second', \
         next_attempt_at=now()-interval '1 second' \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
pub(crate) async fn status(
    pool: &PgPool,
    scope: &MemoryScope,
    run_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT status FROM public.scarlett_agent_queue \
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(run_id)
    .fetch_optional(pool)
    .await
}
