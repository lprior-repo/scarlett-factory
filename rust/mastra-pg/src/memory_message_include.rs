//! Include windows: for each requested id, its neighbours inside the target's own thread.
//! Neighbours are ordered by `(createdAt, id)`; the target itself counts as one of the
//! previous rows, so a window of N previous rows fetches N+1. The list's `resourceId`
//! scopes both the target lookup and the neighbour rows, as Mastra's PG store does.

use sqlx::{PgPool, QueryBuilder};

use crate::memory_messages::{MESSAGE_COLUMNS, MemoryMessage, ORDER_KEY, message_from_row};
use crate::memory_threads::{MESSAGES, MemoryThreadError};

/// One `include` entry of a list request.
#[derive(Clone, Copy, Debug)]
pub struct IncludeSpec<'a> {
    pub id: &'a str,
    pub with_previous: i64,
    pub with_next: i64,
}

/// Window messages for every spec whose target exists (and matches `resource_id`, if given).
pub(crate) async fn include_windows(
    pool: &PgPool,
    specs: &[IncludeSpec<'_>],
    resource_id: Option<&str>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let mut out = Vec::new();
    for spec in specs {
        if let Some(target) = find_target(pool, spec.id, resource_id).await? {
            out.extend(window_around(pool, &target, spec, resource_id).await?);
        }
    }
    Ok(out)
}

async fn find_target(
    pool: &PgPool,
    id: &str,
    resource_id: Option<&str>,
) -> Result<Option<MemoryMessage>, MemoryThreadError> {
    let mut qb = QueryBuilder::new(format!(
        "SELECT {MESSAGE_COLUMNS} FROM {MESSAGES} WHERE id = "
    ));
    qb.push_bind(id);
    if let Some(resource) = resource_id {
        qb.push(r#" AND "resourceId" = "#).push_bind(resource);
    }
    let row = qb.build().fetch_optional(pool).await?;
    row.as_ref().map(message_from_row).transpose()
}

async fn window_around(
    pool: &PgPool,
    target: &MemoryMessage,
    spec: &IncludeSpec<'_>,
    resource_id: Option<&str>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let mut out = neighbours(
        pool,
        target,
        spec.with_previous.max(0) + 1,
        false,
        resource_id,
    )
    .await?;
    if spec.with_next > 0 {
        out.extend(neighbours(pool, target, spec.with_next, true, resource_id).await?);
    }
    Ok(out)
}

/// Rows of the target's thread at or before (or strictly after) the target, nearest first.
async fn neighbours(
    pool: &PgPool,
    target: &MemoryMessage,
    limit: i64,
    after: bool,
    resource_id: Option<&str>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let (cmp, order) = if after { (">", "ASC") } else { ("<=", "DESC") };
    let sql = format!(
        r#"SELECT {MESSAGE_COLUMNS} FROM {MESSAGES}
           WHERE thread_id = $1
             AND ($4::text IS NULL OR "resourceId" = $4)
             AND ({ORDER_KEY}, id) {cmp} (SELECT {ORDER_KEY}, id FROM {MESSAGES} WHERE id = $2)
           ORDER BY {ORDER_KEY} {order}, id {order} LIMIT $3"#
    );
    let rows = sqlx::query(&sql)
        .bind(&target.thread_id)
        .bind(&target.id)
        .bind(limit)
        .bind(resource_id)
        .fetch_all(pool)
        .await?;
    rows.iter().map(message_from_row).collect()
}
