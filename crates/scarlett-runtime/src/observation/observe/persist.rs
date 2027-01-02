use std::fmt::Debug;

use crate::pg::memory_api::MemoryScope;
use crate::pg::thread_store::{
    Thread, ThreadStoreError, patch_thread_scoped_at, patch_thread_tenant_scoped_at_in,
};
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
    let metadata = set_thread_om_metadata(Some(&thread.metadata), om_update);
    Ok(ThreadPatch {
        title: title.map(str::to_owned),
        metadata: match metadata {
            Value::Object(map) => map,
            _ => Map::new(),
        },
    })
}

pub async fn persist_thread_tenant_scoped(
    pool: &PgPool,
    scope: &MemoryScope,
    now_ms: i64,
    thread_id: &str,
    resource_id: &str,
    input: &PersistInput<'_>,
    abort: Option<&dyn AbortCheck>,
) -> Result<Option<PersistedThread>, PersistError> {
    let mut tx = pool.begin().await.map_err(ThreadStoreError::from)?;
    let result = persist_thread_tenant_scoped_in(&mut tx, scope, now_ms, thread_id, resource_id, input, abort).await?;
    tx.commit().await.map_err(ThreadStoreError::from)?;
    Ok(result)
}

pub async fn persist_thread_tenant_scoped_in(
    tx: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    now_ms: i64,
    thread_id: &str,
    resource_id: &str,
    input: &PersistInput<'_>,
    abort: Option<&dyn AbortCheck>,
) -> Result<Option<PersistedThread>, PersistError> {
    let mut planned = None;
    let updated =
        patch_thread_tenant_scoped_at_in(tx, now_ms, thread_id, resource_id, scope, |thread| {
            let patch = plan_thread_patch(thread, input)?;
            if let Some(reason) = abort.and_then(AbortCheck::reason) {
                return Err(PersistError::Aborted(reason));
            }
            let old_title = thread
                .title
                .as_deref()
                .map(|title| js_trim(title).to_owned());
            let fields = (patch.title.clone(), Some(patch.metadata.clone()));
            planned = Some((old_title, patch));
            Ok(fields)
        })
        .await?;
    Ok(updated
        .zip(planned)
        .map(|(thread, (old_title, patch))| PersistedThread {
            old_title,
            patch,
            thread,
        }))
}

pub async fn persist_thread(
    pool: &PgPool,
    now_ms: i64,
    thread_id: &str,
    resource_id: &str,
    input: &PersistInput<'_>,
    abort: Option<&dyn AbortCheck>,
) -> Result<Option<PersistedThread>, PersistError> {
    let mut planned = None;
    let updated = patch_thread_scoped_at(pool, now_ms, thread_id, resource_id, |thread| {
        let patch = plan_thread_patch(thread, input)?;
        if let Some(reason) = abort.and_then(AbortCheck::reason) {
            return Err(PersistError::Aborted(reason));
        }
        let old_title = thread
            .title
            .as_deref()
            .map(|title| js_trim(title).to_owned());
        let fields = (patch.title.clone(), Some(patch.metadata.clone()));
        planned = Some((old_title, patch));
        Ok(fields)
    })
    .await?;
    Ok(updated
        .zip(planned)
        .map(|(thread, (old_title, patch))| PersistedThread {
            old_title,
            patch,
            thread,
        }))
}

fn value_or(primary: Option<&Value>, fallback: Option<&str>) -> Option<Value> {
    match primary {
        Some(value) if !value.is_null() => Some(value.clone()),
        _ => fallback.map(|text| Value::String(text.to_owned())),
    }
}
