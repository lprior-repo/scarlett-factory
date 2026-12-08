//! Generation lineage reads: `getObservationalMemoryHistory` (`@mastra/pg` `dist/index.js:15364`)
//! and `getLineageHead` (`@mastra/memory` `dist/src-CHDmfrJu.js:33652`).

use mastra_memory::om::record::ObservationalMemoryRecord;
use sqlx::PgPool;

use crate::om_record::{
    GENERATION_ORDER, OmRecordError, SELECT_RECORD, get_observational_memory, lookup_key,
    record_from_row,
};

/// `getObservationalMemoryHistory` with the default ordering: the newest generation first, at
/// most `limit` rows, scoped to the same lookup key as `getObservationalMemory`.
pub async fn get_observational_memory_history(
    pool: &PgPool,
    thread_id: Option<&str>,
    resource_id: &str,
    limit: i64,
) -> Result<Vec<ObservationalMemoryRecord>, OmRecordError> {
    let rows = sqlx::query(&format!(
        "{SELECT_RECORD} WHERE \"lookupKey\" = $1 ORDER BY {GENERATION_ORDER} LIMIT $2"
    ))
    .bind(lookup_key(thread_id, resource_id))
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(record_from_row).collect()
}

/// `getLineageHead`: the live head of `origin`'s lineage, or `None` when the lineage is gone or
/// `origin` is no longer part of it. A head at or below `origin`'s generation is not a successor.
pub async fn lineage_head(
    pool: &PgPool,
    origin: &ObservationalMemoryRecord,
) -> Result<Option<ObservationalMemoryRecord>, OmRecordError> {
    let thread_id = origin.thread_id.as_deref();
    let Some(head) = get_observational_memory(pool, thread_id, &origin.resource_id).await? else {
        return Ok(None);
    };
    if head.id == origin.id {
        return Ok(Some(head));
    }
    if head.generation_count <= origin.generation_count {
        return Ok(None);
    }
    let limit = head.generation_count - origin.generation_count + 3;
    let history =
        get_observational_memory_history(pool, thread_id, &origin.resource_id, limit).await?;
    Ok(history
        .iter()
        .any(|record| record.id == origin.id)
        .then_some(head))
}
