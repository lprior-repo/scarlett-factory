use std::collections::HashSet;

use super::compose::ProcessedObservations;
use crate::memory::om::record::ObservationalMemoryRecord;
use crate::pg::{
    memory_api::MemoryScope,
    om_lifecycle::{
        CommitInput, CommitOutcome, OmClock, OmLifecycleError, commit_active_observations,
        commit_active_observations_tenant_scoped_in,
    },
    om_lineage::{lineage_head, lineage_head_tenant_scoped_in},
    om_record::OmRecordError,
};
use serde_json::Value;
use sqlx::PgPool;

pub const MAX_HEAD_COMMIT_RETRIES: usize = 3;

#[derive(Clone, Debug, PartialEq)]
pub struct Composed {
    pub observations: String,
    pub observation_tokens: f64,
    pub last_observed_at_ms: i64,
    pub observed_message_ids: Value,
}

#[derive(Debug)]
pub enum HeadCommit<'a> {
    Applied {
        processed: ProcessedObservations<'a>,
        record: ObservationalMemoryRecord,
    },
    AlreadyCovered {
        processed: ProcessedObservations<'a>,
        record: ObservationalMemoryRecord,
    },
    NoLiveHead,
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

pub struct CommitHooks<R, B> {
    pub recompose: R,
    pub before_cas: B,
}

pub async fn commit_to_head_tenant_scoped<'a, E, R, B>(
    pool: &PgPool,
    scope: &MemoryScope,
    clock: &dyn OmClock,
    target: ObservationalMemoryRecord,
    composed_from: String,
    processed: ProcessedObservations<'a>,
    cycle_message_ids: &[String],
    hooks: CommitHooks<R, B>,
) -> Result<HeadCommit<'a>, CommitError<E>>
where
    R: FnMut(&ObservationalMemoryRecord) -> Result<ProcessedObservations<'a>, E>,
    B: AsyncFnMut(),
{
    let mut tx = pool.begin().await.map_err(OmRecordError::from)?;
    let result = commit_to_head_tenant_scoped_in(&mut tx, scope, clock, target, composed_from, processed, cycle_message_ids, hooks).await?;
    tx.commit().await.map_err(OmRecordError::from)?;
    Ok(result)
}

pub async fn commit_to_head_tenant_scoped_in<'a, E, R, B>(
    tx: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    clock: &dyn OmClock,
    mut target: ObservationalMemoryRecord,
    mut composed_from: String,
    mut processed: ProcessedObservations<'a>,
    cycle_message_ids: &[String],
    mut hooks: CommitHooks<R, B>,
) -> Result<HeadCommit<'a>, CommitError<E>>
where
    R: FnMut(&ObservationalMemoryRecord) -> Result<ProcessedObservations<'a>, E>,
    B: AsyncFnMut(),
{
    for _attempt in 0..=MAX_HEAD_COMMIT_RETRIES {
        let Some(head) = lineage_head_tenant_scoped_in(&mut *tx, scope, &target).await? else {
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
            processed = (hooks.recompose)(&target).map_err(CommitError::Recompose)?;
        }
        (hooks.before_cas)().await;
        let outcome = commit_active_observations_tenant_scoped_in(
            &mut *tx,
            scope,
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
    R: FnMut(&ObservationalMemoryRecord) -> Result<ProcessedObservations<'a>, E>,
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
            processed = (hooks.recompose)(&target).map_err(CommitError::Recompose)?;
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
