//! The thread step of `ObservationStrategy.persist` (`@mastra/memory` `dist/src-CHDmfrJu.js:34521`):
//! reads the thread, then writes its title and `mastra.om` metadata. The commit to the observation
//! record and the group indexing run before it, and the `alreadyCovered` skip is the caller's.

use std::{
    fmt::Debug,
    sync::atomic::{AtomicBool, Ordering},
};

use mastra_pg::thread_store::{Thread, ThreadStoreError, get_thread_by_id, patch_thread_at};
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::js_text::js_trim;
use super::temporal::TemporalMessage;
use super::thread_metadata::{
    ExtractorSlot, InvalidTimestamp, ThreadOmUpdate, UnsafeMetadataPath,
    build_thread_metadata_from_extracted_values, last_observed_message_cursor,
    set_thread_om_metadata,
};
use super::thread_title::{ThreadState, resolve_thread_title_update};

/// The `processed` fields `persist` reads. `extractors` is already resolved to
/// `processed.extractors ?? observationConfig.extractors`.
#[derive(Clone, Copy, Debug)]
pub struct PersistInput<'a> {
    pub thread_title: Option<&'a str>,
    pub suggested_continuation: Option<&'a str>,
    pub current_task: Option<&'a str>,
    /// `processed.extractedValues` as `(slug, value)` pairs, last occurrence winning.
    pub extracted_values: &'a [(String, Value)],
    pub extractors: &'a [ExtractorSlot<'a>],
    pub messages: &'a [TemporalMessage],
}

/// The write `persist` hands to `storage.patchThread`.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadPatch {
    /// The title to store, or `None` when the stored title stays.
    pub title: Option<String>,
    pub metadata: Map<String, Value>,
}

/// A thread after `persist` patched it.
#[derive(Debug)]
pub struct PersistedThread {
    /// `thread.title?.trim()` as read before the patch.
    pub old_title: Option<String>,
    pub patch: ThreadPatch,
    pub thread: Thread,
}

#[derive(Debug, thiserror::Error)]
pub enum PersistError {
    #[error(transparent)]
    Metadata(#[from] UnsafeMetadataPath),
    #[error(transparent)]
    Cursor(#[from] InvalidTimestamp),
    #[error(transparent)]
    Store(#[from] ThreadStoreError),
    #[error("the thread was aborted before its patch")]
    Aborted,
}

/// The dist's `opts.abortSignal`: checked right before the thread patch, as `throwIfAborted` is.
pub trait AbortCheck: Debug + Sync {
    fn is_aborted(&self) -> bool;
}

impl AbortCheck for AtomicBool {
    fn is_aborted(&self) -> bool {
        self.load(Ordering::SeqCst)
    }
}

/// The patch `persist` builds from a thread it has read. Pure: no I/O.
pub fn plan_thread_patch(
    thread: &Thread,
    input: &PersistInput<'_>,
) -> Result<ThreadPatch, PersistError> {
    let title = resolve_thread_title_update(
        ThreadState {
            title: thread.title.as_deref(),
            metadata: &thread.metadata,
        },
        input.thread_title,
    );
    let built =
        build_thread_metadata_from_extracted_values(input.extractors, input.extracted_values)?;
    let om_update = ThreadOmUpdate {
        suggested_response: value_or(built.get("suggestedResponse"), input.suggested_continuation),
        current_task: value_or(built.get("currentTask"), input.current_task),
        thread_title: value_or(built.get("threadTitle"), input.thread_title),
        extracted: built
            .get("extracted")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        last_observed_message_cursor: last_observed_message_cursor(input.messages)?,
    };
    let metadata = set_thread_om_metadata(Some(&thread.metadata), &om_update);
    Ok(ThreadPatch {
        title: title.map(str::to_owned),
        metadata: match metadata {
            Value::Object(map) => map,
            // `set_thread_om_metadata` always returns an object.
            _ => Map::new(),
        },
    })
}

/// Reads the thread, plans the patch and writes it. `Ok(None)` when the thread does not exist,
/// and then nothing is written.
pub async fn persist_thread(
    pool: &PgPool,
    now_ms: i64,
    thread_id: &str,
    input: &PersistInput<'_>,
    abort: Option<&dyn AbortCheck>,
) -> Result<Option<PersistedThread>, PersistError> {
    let Some(thread) = get_thread_by_id(pool, thread_id, None).await? else {
        return Ok(None);
    };
    let old_title = thread
        .title
        .as_deref()
        .map(|title| js_trim(title).to_owned());
    let patch = plan_thread_patch(&thread, input)?;
    // `throwIfAborted` runs once the thread exists and its patch is planned, before `patchThread`.
    if abort.is_some_and(|abort| abort.is_aborted()) {
        return Err(PersistError::Aborted);
    }
    let Some(patched) = patch_thread_at(
        pool,
        now_ms,
        thread_id,
        patch.title.as_deref(),
        Some(patch.metadata.clone()),
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(PersistedThread {
        old_title,
        patch,
        thread: patched,
    }))
}

/// `a ?? b` over JSON: a `null` or missing `a` falls back to `b`.
fn value_or(primary: Option<&Value>, fallback: Option<&str>) -> Option<Value> {
    match primary {
        Some(value) if !value.is_null() => Some(value.clone()),
        _ => fallback.map(|text| Value::String(text.to_owned())),
    }
}
