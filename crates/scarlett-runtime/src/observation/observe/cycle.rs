use crate::memory::om::record::ObservationalMemoryRecord;
use crate::pg::{om_lifecycle::OmClock, om_lineage::lineage_head, om_record::OmRecordError};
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

#[derive(Clone, Copy, Debug)]
pub struct CycleInput<'a> {
    pub origin: &'a ObservationalMemoryRecord,
    pub composed_from: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub messages: &'a [TemporalMessage],
    pub config_extractors: &'a [ExtractorSlot<'a>],
    pub abort: Option<&'a dyn AbortCheck>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotCommitted {
    RecordCleared,
    HeadKeptChanging,
}

#[derive(Debug)]
pub enum CycleOutcome<'a> {
    NotCommitted(NotCommitted),
    Committed {
        processed: Box<ProcessedObservations<'a>>,
        record: Box<ObservationalMemoryRecord>,
        already_covered: bool,
        index: Option<IndexSummary>,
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
    R: FnMut(&ObservationalMemoryRecord) -> Result<ProcessedObservations<'a>, E>,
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
        input.resource_id,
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
