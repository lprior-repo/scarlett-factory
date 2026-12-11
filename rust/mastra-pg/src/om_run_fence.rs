use sqlx::{PgPool, Postgres, Transaction};

use crate::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};

const RUN_FENCES_TABLE: &str = "public.mastra_memory_run_fences";

pub async fn raise_run_fence(pool: &PgPool, fence: RunWriteFence<'_>) -> Result<bool, sqlx::Error> {
    let claimed: Option<String> = sqlx::query_scalar(&format!(
        r#"INSERT INTO {RUN_FENCES_TABLE} AS f ("runId", generation, "ownerId")
           VALUES ($1, $2, $3)
           ON CONFLICT ("runId") DO UPDATE
             SET generation = EXCLUDED.generation, "ownerId" = EXCLUDED."ownerId", "retiredAt" = NULL
           WHERE f.generation < EXCLUDED.generation
              OR (f.generation = EXCLUDED.generation AND f."ownerId" = EXCLUDED."ownerId")
           RETURNING "runId""#
    ))
    .bind(fence.run_id)
    .bind(fence.generation)
    .bind(fence.owner_id)
    .fetch_optional(pool)
    .await?;
    Ok(claimed.is_some())
}

pub(crate) async fn assert_run_fence(
    tx: &mut Transaction<'_, Postgres>,
    fence: RunWriteFence<'_>,
    operation: &'static str,
) -> Result<(), WorkflowWriteFenceError> {
    let accepted: Option<bool> = sqlx::query_scalar(&format!(
        r#"SELECT generation = $2 AND "ownerId" = $3
           FROM {RUN_FENCES_TABLE} WHERE "runId" = $1 FOR SHARE"#
    ))
    .bind(fence.run_id)
    .bind(fence.generation)
    .bind(fence.owner_id)
    .fetch_optional(&mut **tx)
    .await?;
    if accepted == Some(true) {
        return Ok(());
    }
    Err(WorkflowWriteFenceError::Conflict {
        run_id: fence.run_id.to_owned(),
        generation: fence.generation,
        owner_id: fence.owner_id.to_owned(),
        operation,
    })
}
