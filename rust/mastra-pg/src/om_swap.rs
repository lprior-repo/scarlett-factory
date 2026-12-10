//! `swapBufferedToActive` (`@mastra/pg` `dist/index.js:15992-16125`): move the leading buffered
//! observation chunks into `activeObservations` in one transaction. Order matches the dist: run
//! fence, row lock, supersession check, chunk selection, then the guarded UPDATE.

use std::collections::HashMap;

use sqlx::{PgConnection, PgPool};
use thiserror::Error;

use crate::om_js::{Prim, js_sum_round, number_to_string};
use crate::om_lifecycle::{OmClock, OmLifecycleError, fetch_record, lock_row, naive_ts, zoned_ts};
use crate::om_record::OM_TABLE;
use crate::om_run_fence::assert_run_fence;
use crate::om_swap_chunks::{chunk_facts, message_tokens_of, persisted_chunks, pg_json};
use crate::om_swap_plan::chunks_to_activate;
pub use crate::om_swap_result::{Activated, PerChunk, SwapResult};
use crate::om_time::{format_iso_ms, parse_iso_ms};
use crate::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};

#[derive(Debug, Error)]
pub enum OmSwapError {
    #[error("PostgreSQL query failed for observational memory")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Lifecycle(#[from] OmLifecycleError),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    /// The dist's `MastraError` `SWAP_BUFFERED_TO_ACTIVE` / `NOT_FOUND`.
    #[error("Observational memory record not found: {id}")]
    NotFound { id: String },
    /// The dist's `toISOString()` on an invalid `Date` (`RangeError`).
    #[error("Invalid time value")]
    InvalidTime,
    #[error("buffered observation chunk has a missing or malformed `{field}`")]
    MalformedChunk { field: &'static str },
    /// The dist's `toPgJson` key check (`sanitize-json.ts`): two keys equal after NUL removal.
    #[error("JSON keys collide after PostgreSQL normalization: {key}")]
    KeyCollision { key: String },
}

/// Input to `swapBufferedToActive` (`dist/index.js:15992`). `refreshed` is the dist's
/// `bufferedChunks`: `(chunk id, messageTokens)` pairs that replace a stored chunk's message
/// tokens for selection and activation. Chunks left buffered keep their stored values.
#[derive(Clone, Copy, Debug)]
pub struct SwapInput<'a> {
    pub id: &'a str,
    pub activation_ratio: f64,
    pub message_tokens_threshold: f64,
    pub current_pending_tokens: f64,
    pub force_max_activation: bool,
    /// The dist's `input.lastObservedAt`; `None` falls back to the latest activated chunk's stamp,
    /// then the clock.
    pub last_observed_at_ms: Option<i64>,
    pub refreshed: &'a [(&'a str, f64)],
}

/// Run the swap in one transaction. A fence that is not current, or a missing row, fails the
/// whole transaction.
pub async fn swap_buffered_to_active(
    pool: &PgPool,
    input: SwapInput<'_>,
    fence: Option<RunWriteFence<'_>>,
    clock: &dyn OmClock,
) -> Result<SwapResult, OmSwapError> {
    let now_ms = clock.now_ms();
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_run_fence(&mut tx, fence, "swapBufferedToActive").await?;
    }
    let result = swap_locked(&mut tx, &input, now_ms, clock).await?;
    tx.commit().await?;
    Ok(result)
}

async fn swap_locked(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    input: &SwapInput<'_>,
    now_ms: i64,
    clock: &dyn OmClock,
) -> Result<SwapResult, OmSwapError> {
    let conn: &mut PgConnection = tx;
    let locked = lock_row(&mut *conn, input.id)
        .await?
        .ok_or_else(|| OmSwapError::NotFound {
            id: input.id.to_owned(),
        })?;
    // `if (record.supersededBy)`: a JS truthiness check, so an empty id is not superseded.
    if locked
        .superseded_by
        .as_deref()
        .is_some_and(|by| !by.is_empty())
    {
        return Ok(SwapResult::retired());
    }
    let record = fetch_record(&mut *conn, input.id).await?;
    let stored = persisted_chunks(record.buffered_observation_chunks);
    if stored.is_empty() {
        return Ok(SwapResult::empty());
    }
    let refreshed: HashMap<&str, f64> = input.refreshed.iter().copied().collect();
    let prims: Vec<Prim<'_>> = stored
        .iter()
        .map(|raw| message_tokens_of(raw, &refreshed))
        .collect();
    let count = chunks_to_activate(
        &prims,
        input.current_pending_tokens,
        input.message_tokens_threshold,
        input.activation_ratio,
        input.force_max_activation,
    );
    let facts = stored[..count]
        .iter()
        .map(|raw| chunk_facts(raw, &refreshed))
        .collect::<Result<Vec<_>, _>>()?;

    let observations = facts
        .iter()
        .map(|chunk| chunk.observations_text.as_ref())
        .collect::<Vec<_>>()
        .join("\n\n");
    let observation_tokens = js_sum_round(facts.iter().map(|chunk| &chunk.token_count));
    let message_tokens_activated = js_sum_round(prims[..count].iter());
    let messages_activated: usize = facts.iter().map(|chunk| chunk.message_ids.len()).sum();
    let activated_cycle_ids: Vec<String> = facts
        .iter()
        .filter_map(|chunk| chunk.cycle_id)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    let activated_message_ids: Vec<String> = facts
        .iter()
        .flat_map(|chunk| chunk.message_ids.iter().map(|id| (*id).to_owned()))
        .collect();

    // `lastObservedAt = input ?? latest activated chunk's stamp ?? new Date()` (`:16068`).
    let last_observed_ms = match input.last_observed_at_ms {
        Some(ms) => ms,
        None => match facts.last().and_then(|chunk| chunk.last_observed_at) {
            Some(text) if !text.is_empty() => parse_iso_ms(text).ok_or(OmSwapError::InvalidTime)?,
            _ => clock.now_ms(),
        },
    };
    // `maxObservationCursor(record.lastObservedAtZ, lastObservedAt)` (`dist/index.js:13119`).
    let cursor_ms = locked
        .last_observed_at_ms
        .map_or(last_observed_ms, |stored| stored.max(last_observed_ms));
    let boundary = format!(
        "\n\n--- message boundary ({}) ---\n\n",
        format_iso_ms(last_observed_ms).ok_or(OmSwapError::InvalidTime)?
    );
    // Chunks left buffered keep their stored values (`persistedChunks.slice`), not the refreshed ones.
    let remaining_json = (count < stored.len())
        .then(|| pg_json(&stored[count..]))
        .transpose()?;

    let outcome = sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET
            "activeObservations" = CASE
              WHEN "activeObservations" IS NOT NULL AND "activeObservations" != ''
              THEN "activeObservations" || $8 || $1
              ELSE $1
            END,
            "observationTokenCount" = COALESCE("observationTokenCount", 0) + $2::integer,
            "pendingMessageTokens" = GREATEST(0, COALESCE("pendingMessageTokens", 0) - $3::integer),
            "bufferedObservationChunks" = $4::jsonb,
            "lastObservedAt" = {cursor_naive}, "lastObservedAtZ" = {cursor_zoned},
            "updatedAt" = {now_naive}, "updatedAtZ" = {now_zoned}
          WHERE id = $7
            AND "supersededBy" IS NULL
            AND "bufferedObservationChunks" IS NOT NULL
            AND "bufferedObservationChunks"::text != '[]'"#,
        cursor_naive = naive_ts(5),
        cursor_zoned = zoned_ts(5),
        now_naive = naive_ts(6),
        now_zoned = zoned_ts(6),
    ))
    .bind(&observations)
    .bind(number_to_string(observation_tokens))
    .bind(number_to_string(message_tokens_activated))
    .bind(remaining_json)
    .bind(cursor_ms)
    .bind(now_ms)
    .bind(input.id)
    .bind(&boundary)
    .execute(&mut *conn)
    .await?;
    if outcome.rows_affected() == 0 {
        return Ok(SwapResult::empty());
    }

    let latest = facts.last();
    Ok(SwapResult {
        chunks_activated: count,
        message_tokens_activated,
        observation_tokens_activated: observation_tokens,
        messages_activated,
        activated_cycle_ids,
        activated_message_ids,
        retired: false,
        activated: Some(Activated {
            observations,
            per_chunk: facts
                .iter()
                .map(|chunk| PerChunk {
                    cycle_id: chunk.cycle_id.unwrap_or("").to_owned(),
                    message_tokens: chunk.message_tokens.clone(),
                    observation_tokens: chunk.token_count_json.cloned(),
                    message_count: chunk.message_ids.len(),
                    observations: chunk.observations_json.cloned(),
                })
                .collect(),
            suggested_continuation: latest.and_then(|c| c.suggested_continuation.cloned()),
            current_task: latest.and_then(|c| c.current_task.cloned()),
        }),
    })
}
