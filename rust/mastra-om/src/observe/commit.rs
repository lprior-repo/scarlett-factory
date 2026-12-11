//! `commitActiveObservationsToHead` (`@mastra/memory` `dist/src-CHDmfrJu.js:34075`): commits one
//! cycle's composed observations to the live head of the record's lineage. When a newer
//! generation has landed the observations are recomposed against that head and the commit is
//! retried, up to `MAX_HEAD_COMMIT_RETRIES` times.

use std::collections::HashSet;

use super::compose::ProcessedObservations;
use mastra_memory::om::record::ObservationalMemoryRecord;
use mastra_pg::{
    om_lifecycle::{
        CommitInput, CommitOutcome, OmClock, OmLifecycleError, commit_active_observations,
    },
    om_lineage::lineage_head,
    om_record::OmRecordError,
};
use serde_json::Value;
use sqlx::PgPool;

/// `MAX_HEAD_COMMIT_RETRIES` (`dist/src-CHDmfrJu.js:33780`).
pub const MAX_HEAD_COMMIT_RETRIES: usize = 3;

/// The observations one cycle wants to write (`processed` in the dist).
#[derive(Clone, Debug, PartialEq)]
pub struct Composed {
    pub observations: String,
    pub observation_tokens: f64,
    pub last_observed_at_ms: i64,
    pub observed_message_ids: Value,
}

/// How `commit_to_head` finished.
#[derive(Debug)]
pub enum HeadCommit<'a> {
    /// The processed observations were written to `record`.
    Applied {
        processed: ProcessedObservations<'a>,
        record: ObservationalMemoryRecord,
    },
    /// `record` already holds every message this cycle observed; nothing was written. The
    /// observations, tokens and group are the head's.
    AlreadyCovered {
        processed: ProcessedObservations<'a>,
        record: ObservationalMemoryRecord,
    },
    /// The lineage has no live head.
    NoLiveHead,
    /// Every attempt was retired or conflicted with a concurrent write.
    RetriesExhausted,
}

#[derive(Debug, thiserror::Error)]
pub enum CommitError<E> {
    #[error(transparent)]
    Lineage(#[from] OmRecordError),
    #[error(transparent)]
    Lifecycle(#[from] OmLifecycleError),
    #[error("recomposing observations against the head failed: {0}")]
    Recompose(E),
}

/// `headCoversCycle`: the head already lists every message of this cycle. An empty cycle is never
/// covered.
fn head_covers_cycle(head: &ObservationalMemoryRecord, cycle_message_ids: &[String]) -> bool {
    if cycle_message_ids.is_empty() {
        return false;
    }
    let Some(observed) = head.observed_message_ids.as_ref().and_then(Value::as_array) else {
        return false;
    };
    let observed: HashSet<&str> = observed.iter().filter_map(Value::as_str).collect();
    cycle_message_ids
        .iter()
        .all(|id| observed.contains(id.as_str()))
}

/// Commits `processed` to the head of `target`'s lineage.
///
/// The seams a head commit takes from its caller. `recompose` rebuilds the cycle against a head
/// that moved. `before_cas` runs once per attempt, after the head is read and before the
/// conditional commit, so a write from another connection can land inside that window. The dist
/// has no such point; production callers pass a no-op.
pub struct CommitHooks<R, B> {
    pub recompose: R,
    pub before_cas: B,
}

/// `composed_from` is the `activeObservations` the cycle was composed against. `hooks.recompose`
/// is called with a head whose observations differ, and returns the cycle's processed observations
/// composed against it. The commit itself is row-locked and conditional on `composed_from`
/// (`commit_active_observations`), so a concurrent write surfaces as `Conflict` and is retried.
pub async fn commit_to_head<'a, E, R, B>(
    pool: &PgPool,
    clock: &dyn OmClock,
    mut target: ObservationalMemoryRecord,
    mut composed_from: String,
    mut processed: ProcessedObservations<'a>,
    cycle_message_ids: &[String],
    mut hooks: CommitHooks<R, B>,
) -> Result<HeadCommit<'a>, CommitError<E>>
where
    R: AsyncFnMut(&ObservationalMemoryRecord) -> Result<ProcessedObservations<'a>, E>,
    B: AsyncFnMut(),
{
    for _attempt in 0..=MAX_HEAD_COMMIT_RETRIES {
        let Some(head) = lineage_head(pool, &target).await? else {
            return Ok(HeadCommit::NoLiveHead);
        };
        if head.id != target.id || head.active_observations != composed_from {
            if head_covers_cycle(&head, cycle_message_ids) {
                processed.composed.observations = head.active_observations.clone();
                processed.composed.observation_tokens = head.observation_token_count as f64;
                processed.new_observation_group = None;
                return Ok(HeadCommit::AlreadyCovered {
                    processed,
                    record: head,
                });
            }
            composed_from = head.active_observations.clone();
            target = head;
            processed = (hooks.recompose)(&target)
                .await
                .map_err(CommitError::Recompose)?;
        }
        (hooks.before_cas)().await;
        let outcome = commit_active_observations(
            pool,
            CommitInput {
                id: &target.id,
                observations: &processed.composed.observations,
                token_count: processed.composed.observation_tokens,
                last_observed_at_ms: processed.composed.last_observed_at_ms,
                expected_active_observations: Some(composed_from.as_str()),
                observed_message_ids: Some(&processed.composed.observed_message_ids),
            },
            clock,
        )
        .await?;
        match outcome {
            CommitOutcome::Applied => {
                return Ok(HeadCommit::Applied {
                    processed,
                    record: target,
                });
            }
            CommitOutcome::Retired | CommitOutcome::Conflict => {}
        }
    }
    Ok(HeadCommit::RetriesExhausted)
}
