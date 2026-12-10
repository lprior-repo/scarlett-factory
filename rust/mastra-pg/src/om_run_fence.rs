//! Run fences on `public.mastra_memory_run_fences`, ported from `@mastra/pg` (`dist/index.js`):
//! `raiseRunFence` (13649) and `assertRunFence` (13214). The observational-memory write path
//! asserts a fence before it locks the record row.

use sqlx::{PgPool, Postgres, Transaction};

use crate::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};

const RUN_FENCES_TABLE: &str = "public.mastra_memory_run_fences";

/// `raiseRunFence` (`dist/index.js:13649`): claim a run's fence for a newer generation, or the
/// same generation and owner. Returns whether the claim was taken.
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

/// `assertRunFence` (`dist/index.js:13214`): the fence row lock is taken `FOR SHARE` and the
/// fence is accepted only when its generation and owner are the current ones. `retiredAt` is not
/// consulted, as in the dist.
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
