use super::memory_api::MemoryScope;
use crate::memory::om::record::ObservationalMemoryRecord;
use sqlx::PgPool;

use crate::pg::om_record::{
    GENERATION_ORDER, OmRecordError, SELECT_RECORD, get_observational_memory,
    get_observational_memory_tenant_scoped, lookup_key, record_from_row,
};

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

pub async fn lineage_head_tenant_scoped(
    pool: &PgPool,
    scope: &MemoryScope,
    origin: &ObservationalMemoryRecord,
) -> Result<Option<ObservationalMemoryRecord>, OmRecordError> {
    let mut connection = pool.acquire().await?;
    lineage_head_tenant_scoped_in(&mut connection, scope, origin).await
}

pub async fn lineage_head_tenant_scoped_in(
    connection: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    origin: &ObservationalMemoryRecord,
) -> Result<Option<ObservationalMemoryRecord>, OmRecordError> {
    let thread_id = origin.thread_id.as_deref();
    let Some(head) =
        get_observational_memory_tenant_scoped(&mut *connection, scope, thread_id, &origin.resource_id).await?
    else {
        return Ok(None);
    };
    if head.id == origin.id {
        return Ok(Some(head));
    }
    if head.generation_count <= origin.generation_count {
        return Ok(None);
    }
    let limit = head.generation_count - origin.generation_count + 3;
    let rows = sqlx::query(&format!(
        "{SELECT_RECORD} WHERE \"lookupKey\" = $1 AND org_id = $2 AND project_id = $3 ORDER BY {GENERATION_ORDER} LIMIT $4"
    ))
    .bind(lookup_key(thread_id, &origin.resource_id))
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(limit)
    .fetch_all(&mut *connection)
    .await?;
    let history = rows
        .iter()
        .map(record_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(history
        .iter()
        .any(|record| record.id == origin.id)
        .then_some(head))
}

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
