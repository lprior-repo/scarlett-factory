use std::fmt::Debug;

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

#[derive(Clone, Copy, Debug)]
pub struct PersistInput<'a> {
    pub thread_title: Option<&'a str>,
    pub suggested_continuation: Option<&'a str>,
    pub current_task: Option<&'a str>,
    pub extracted_values: &'a [(String, Value)],
    pub extractors: &'a [ExtractorSlot<'a>],
    pub messages: &'a [TemporalMessage],
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThreadPatch {
    pub title: Option<String>,
    pub metadata: Map<String, Value>,
}

#[derive(Debug)]
pub struct PersistedThread {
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
    Aborted(Value),
}

pub trait AbortCheck: Debug + Sync {
    fn reason(&self) -> Option<Value>;
}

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
            _ => Map::new(),
        },
    })
}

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
    if let Some(reason) = abort.and_then(|abort| abort.reason()) {
        return Err(PersistError::Aborted(reason));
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

fn value_or(primary: Option<&Value>, fallback: Option<&str>) -> Option<Value> {
    match primary {
        Some(value) if !value.is_null() => Some(value.clone()),
        _ => fallback.map(|text| Value::String(text.to_owned())),
    }
}
