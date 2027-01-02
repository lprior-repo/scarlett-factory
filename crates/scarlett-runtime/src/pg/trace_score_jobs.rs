use sqlx::PgPool;

pub const LEASE_MS: i64 = 60_000;

pub struct NewJob<'a> {
    pub id: &'a str,
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub project_id: Option<&'a str>,
    pub scorer_id: &'a str,
    pub trace_id: &'a str,
    pub span_id: Option<&'a str>,
    pub owner_id: &'a str,
}

pub async fn insert_jobs(
    pool: &PgPool,
    jobs: &[NewJob<'_>],
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    for job in jobs {
        sqlx::query(
            "INSERT INTO public.scarlett_trace_score_jobs
                (id, org_id, user_id, project_id, scorer_id, trace_id, span_id,
                 status, owner_id, lease_until)
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'accepted', $8,
                     now() + $9 * interval '1 millisecond')",
        )
        .bind(job.id)
        .bind(job.org_id)
        .bind(job.user_id)
        .bind(job.project_id)
        .bind(job.scorer_id)
        .bind(job.trace_id)
        .bind(job.span_id)
        .bind(job.owner_id)
        .bind(LEASE_MS)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await
}

pub async fn mark_running(
    pool: &PgPool,
    id: &str,
    owner_id: &str,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.scarlett_trace_score_jobs
         SET status = 'running', lease_until = now() + $3 * interval '1 millisecond',
             updated_at = now()
         WHERE id = $1 AND owner_id = $2 AND status = 'accepted'",
    )
    .bind(id)
    .bind(owner_id)
    .bind(LEASE_MS)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

pub async fn record_completed(
    pool: &PgPool,
    id: &str,
    owner_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_trace_score_jobs
         SET status = 'completed', lease_until = now(), updated_at = now()
         WHERE id = $1 AND owner_id = $2 AND status IN ('accepted', 'running')",
    )
    .bind(id)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_failed(
    pool: &PgPool,
    id: &str,
    owner_id: &str,
    failure: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_trace_score_jobs
         SET status = 'failed', failure = $3, lease_until = now(), updated_at = now()
         WHERE id = $1 AND owner_id = $2 AND status IN ('accepted', 'running')",
    )
    .bind(id)
    .bind(owner_id)
    .bind(failure)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn recover_expired(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let failed = sqlx::query(
        "UPDATE public.scarlett_trace_score_jobs
         SET status = 'failed',
             failure = 'The server that accepted this trace score stopped before the score was recorded; the score was not rerun',
             lease_until = now(),
             updated_at = now()
         WHERE status IN ('accepted', 'running') AND lease_until <= now()",
    )
    .execute(pool)
    .await?
    .rows_affected();
    Ok(failed)
}
