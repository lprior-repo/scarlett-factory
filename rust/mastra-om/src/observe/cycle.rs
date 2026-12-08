//! One observer cycle's persist step: `SyncObservationStrategy.persist` in `@mastra/memory`
//! (`dist/src-CHDmfrJu.js:34521`). The cycle's observations are committed to the lineage head
//! first. The new group is then indexed and the thread patched, and both are skipped when the
//! head already covered the cycle.

use mastra_memory::om::record::ObservationalMemoryRecord;
use mastra_pg::{om_lifecycle::OmClock, om_lineage::lineage_head, om_record::OmRecordError};
use serde_json::Value;
use sqlx::PgPool;

use super::commit::{CommitError, CommitHooks, HeadCommit, commit_to_head};
use super::compose::ProcessedObservations;
use super::index::{
    GroupToIndex, IndexSummary, ObservationIndexer, RetryPolicy, index_new_observation_groups,
};
use super::persist::{AbortCheck, PersistError, PersistInput, PersistedThread, persist_thread};
use super::temporal::TemporalMessage;
use super::thread_metadata::ExtractorSlot;

/// What the cycle's persist step is given: `this.opts` and `composedFrom` in the dist.
#[derive(Clone, Copy, Debug)]
pub struct CycleInput<'a> {
    /// The record the observer ran against. Its lineage head is the commit target.
    pub origin: &'a ObservationalMemoryRecord,
    /// The `activeObservations` the cycle was composed against.
    pub composed_from: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub messages: &'a [TemporalMessage],
    /// `observationConfig.extractors`, used when `processed.extractors` is unset.
    pub config_extractors: &'a [ExtractorSlot<'a>],
    /// The dist's `opts.abortSignal`. Checked before the thread patch; `None` never aborts.
    pub abort: Option<&'a dyn AbortCheck>,
}

/// Why the cycle did not commit (`{status: "not-committed"}` in the dist).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotCommitted {
    /// The lineage has no live record: the observational memory record was cleared.
    RecordCleared,
    /// Every commit attempt lost its head: the observational memory head kept changing.
    HeadKeptChanging,
}

#[derive(Debug)]
pub enum CycleOutcome<'a> {
    NotCommitted(NotCommitted),
    Committed {
        processed: Box<ProcessedObservations<'a>>,
        record: Box<ObservationalMemoryRecord>,
        /// The head already held this cycle, so nothing new was written or indexed.
        already_covered: bool,
        /// Present only when a new group was indexed.
        index: Option<IndexSummary>,
        /// Present only when the thread exists and was patched. The caller emits the
        /// thread-update marker from `patch.title` when it is set.
        thread: Option<Box<PersistedThread>>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum CycleError<E> {
    #[error(transparent)]
    Lineage(#[from] OmRecordError),
    #[error(transparent)]
    Commit(#[from] CommitError<E>),
    #[error(transparent)]
    Thread(#[from] PersistError),
}

/// Commits one cycle's observations, indexes its new group and patches its thread. `hooks.recompose`
/// is called when the head has moved, as `commit_to_head` documents.
pub async fn persist_observation_cycle<'a, I, E, R, B>(
    pool: &PgPool,
    clock: &dyn OmClock,
    indexer: &I,
    policy: RetryPolicy,
    input: CycleInput<'a>,
    processed: ProcessedObservations<'a>,
    hooks: CommitHooks<R, B>,
) -> Result<CycleOutcome<'a>, CycleError<E>>
where
    I: ObservationIndexer,
    R: AsyncFnMut(&ObservationalMemoryRecord) -> Result<ProcessedObservations<'a>, E>,
    B: AsyncFnMut(),
{
    let Some(target) = lineage_head(pool, input.origin).await? else {
        return Ok(CycleOutcome::NotCommitted(NotCommitted::RecordCleared));
    };
    let cycle_message_ids: Vec<String> = input.messages.iter().map(|m| m.id.clone()).collect();
    let (processed, record, already_covered) = match commit_to_head(
        pool,
        clock,
        target,
        input.composed_from.to_owned(),
        processed,
        &cycle_message_ids,
        hooks,
    )
    .await?
    {
        HeadCommit::Applied { processed, record } => (processed, record, false),
        HeadCommit::AlreadyCovered { processed, record } => (processed, record, true),
        HeadCommit::NoLiveHead | HeadCommit::RetriesExhausted => {
            return Ok(CycleOutcome::NotCommitted(NotCommitted::HeadKeptChanging));
        }
    };
    if already_covered {
        return Ok(CycleOutcome::Committed {
            processed: Box::new(processed),
            record: Box::new(record),
            already_covered,
            index: None,
            thread: None,
        });
    }
    let index = match processed.new_observation_group.as_ref() {
        Some(group) => Some(
            index_new_observation_groups(
                indexer,
                &[GroupToIndex {
                    group,
                    thread_id: input.thread_id,
                    observed_at: &processed.last_observed_at_iso,
                }],
                input.resource_id,
                &record.id,
                policy,
            )
            .await,
        ),
        None => None,
    };
    let extracted_values: Vec<(String, Value)> = processed
        .extracted_values
        .iter()
        .map(|(slug, value)| (slug.clone(), Value::String(value.clone())))
        .collect();
    let thread = persist_thread(
        pool,
        clock.now_ms(),
        input.thread_id,
        &PersistInput {
            thread_title: processed.thread_title.as_deref(),
            suggested_continuation: processed.suggested_continuation.as_deref(),
            current_task: processed.current_task.as_deref(),
            extracted_values: &extracted_values,
            extractors: processed.extractors.unwrap_or(input.config_extractors),
            messages: input.messages,
        },
        input.abort,
    )
    .await?;
    Ok(CycleOutcome::Committed {
        processed: Box::new(processed),
        record: Box::new(record),
        already_covered,
        index,
        thread: thread.map(Box::new),
    })
}
