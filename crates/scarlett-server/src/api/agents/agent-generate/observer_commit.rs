use scarlett_runtime::memory::om::{message::OmMessage, record::ObservationalMemoryRecord};
use scarlett_runtime::observation::observe::{
    commit::{
        CommitError as HeadCommitError, CommitHooks, HeadCommit, commit_to_head_tenant_scoped_in,
    },
    compose::{ComposeError, ComposeInput, ProcessedObservations, compose},
    observer_output::parse_observer_output,
    persist::{PersistError, PersistInput, persist_thread_tenant_scoped_in},
    prompt::built_in_extractors,
    temporal::TemporalMessage,
    thread_metadata::ExtractorSlot,
    thread_tag::ObservationScope,
};
use scarlett_runtime::pg::{
    memory_api::MemoryScope,
    om_lifecycle::FixedClock,
    om_record::{OmRecordError, get_observational_memory_tenant_scoped},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const EXTRACTOR_SLOTS: [ExtractorSlot<'static>; 3] = [
    ExtractorSlot {
        slug: "current-task",
        metadata_key_path: Some("currentTask"),
    },
    ExtractorSlot {
        slug: "suggested-response",
        metadata_key_path: Some("suggestedResponse"),
    },
    ExtractorSlot {
        slug: "thread-title",
        metadata_key_path: Some("threadTitle"),
    },
];

pub(super) struct CommitResult {
    pub observations: String,
    pub current_task: Option<String>,
    pub suggested_continuation: Option<String>,
    pub extracted_values: Value,
    pub record: ObservationalMemoryRecord,
    pub observation_tokens: u64,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum CommitError {
    #[error("observer output is degenerate or has no observation text")]
    Empty,
    #[error("observational memory record is not thread-scoped")]
    Scope,
    #[error("observer commit did not leave a current record")]
    MissingRecord,
    #[error("observer commit found no live record")]
    NoLiveHead,
    #[error("observer commit could not stabilize the record head")]
    RetriesExhausted,
    #[error(transparent)]
    Compose(#[from] ComposeError),
    #[error(transparent)]
    Head(#[from] HeadCommitError<ComposeError>),
    #[error(transparent)]
    Record(#[from] OmRecordError),
    #[error(transparent)]
    Thread(#[from] PersistError),
}

pub(super) async fn commit(
    tx: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    origin: &ObservationalMemoryRecord,
    messages: &[OmMessage],
    output: &str,
    now_ms: i64,
) -> Result<CommitResult, CommitError> {
    let thread_id = origin.thread_id.as_deref().ok_or(CommitError::Scope)?;
    if origin.scope != "thread" || thread_id.is_empty() || origin.resource_id.is_empty() {
        return Err(CommitError::Scope);
    }

    let extractors = built_in_extractors();
    let parsed = parse_observer_output(output, &extractors);
    if parsed.degenerate || parsed.observations.trim().is_empty() {
        return Err(CommitError::Empty);
    }
    let observations = parsed.observations.clone();
    let mut digest = Sha256::new();
    digest.update(thread_id.as_bytes());
    for message in messages {
        digest.update((message.id.len() as u64).to_be_bytes());
        digest.update(message.id.as_bytes());
    }
    let anchor = format!("{:x}", digest.finalize());
    let anchor = &anchor[..16];
    let recompose = |head: &ObservationalMemoryRecord,
                     output|
     -> Result<ProcessedObservations<'static>, ComposeError> {
        compose(ComposeInput {
            output,
            observer_extractors: Some(&EXTRACTOR_SLOTS),
            existing_observations: Some(&head.active_observations),
            base_observed_message_ids: head.observed_message_ids.clone(),
            thread_id,
            messages,
            scope: ObservationScope::Thread,
            retrieval: true,
            obscure_thread_ids: false,
            anchor_id: anchor,
            now_ms,
        })
    };
    let initial = recompose(origin, parsed)?;
    let cycle_message_ids: Vec<String> =
        messages.iter().map(|message| message.id.clone()).collect();
    let (processed, already_covered) = match commit_to_head_tenant_scoped_in(
        &mut *tx,
        scope,
        &FixedClock(now_ms),
        origin.clone(),
        origin.active_observations.clone(),
        initial,
        &cycle_message_ids,
        CommitHooks {
            recompose: |head: &ObservationalMemoryRecord| {
                recompose(head, parse_observer_output(output, &extractors))
            },
            before_cas: || std::future::ready(()),
        },
    )
    .await?
    {
        HeadCommit::Applied { processed, .. } => (processed, false),
        HeadCommit::AlreadyCovered { processed, .. } => (processed, true),
        HeadCommit::NoLiveHead => return Err(CommitError::NoLiveHead),
        HeadCommit::RetriesExhausted => return Err(CommitError::RetriesExhausted),
    };

    let extracted_values: Vec<_> = processed
        .extracted_values
        .into_iter()
        .map(|(slug, value)| (slug, Value::String(value)))
        .collect();
    if !already_covered && let Some(group) = processed.new_observation_group.as_ref() {
        tracing::warn!(
            group_id = %group.id,
            thread_id,
            resource_id = %origin.resource_id,
            "observation committed without indexing because no observer indexer is configured"
        );
    }

    if !already_covered {
        let temporal_messages: Vec<TemporalMessage> = messages
            .iter()
            .map(|message| TemporalMessage {
                id: message.id.clone(),
                created_at_ms: message.created_at_ms.unwrap_or(now_ms) as f64,
                part_created_at_ms: Vec::new(),
                metadata: message
                    .content
                    .get("metadata")
                    .cloned()
                    .unwrap_or(Value::Null),
            })
            .collect();
        let input = PersistInput {
            thread_title: processed.thread_title.as_deref(),
            suggested_continuation: processed.suggested_continuation.as_deref(),
            current_task: processed.current_task.as_deref(),
            extracted_values: &extracted_values,
            extractors: &EXTRACTOR_SLOTS,
            messages: &temporal_messages,
        };
        persist_thread_tenant_scoped_in(
            &mut *tx,
            scope,
            now_ms,
            thread_id,
            &origin.resource_id,
            &input,
            None,
        )
        .await?
        .ok_or(CommitError::Scope)?;
    }
    let record =
        get_observational_memory_tenant_scoped(&mut *tx, scope, Some(thread_id), &origin.resource_id)
            .await?
            .ok_or(CommitError::MissingRecord)?;

    if record.resource_id != origin.resource_id
        || record.thread_id != origin.thread_id
        || record.scope != "thread"
    {
        return Err(CommitError::Scope);
    }
    Ok(CommitResult {
        observations,
        current_task: processed.current_task,
        suggested_continuation: processed.suggested_continuation,
        extracted_values: Value::Object(extracted_values.into_iter().collect()),
        record,
        observation_tokens: processed.cycle_observation_tokens,
    })
}
