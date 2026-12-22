use sqlx::PgPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolResultCursorKey<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub binding_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolResultCursor {
    pub last_message_created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub async fn get_tool_result_cursor(
    pool: &PgPool,
    key: ToolResultCursorKey<'_>,
) -> Result<Option<ToolResultCursor>, sqlx::Error> {
    let cursor = sqlx::query_as::<_, (i64, i64)>(
        "SELECT FLOOR(EXTRACT(EPOCH FROM last_message_created_at) * 1000)::bigint,
                FLOOR(EXTRACT(EPOCH FROM updated_at) * 1000)::bigint
         FROM factory_tool_result_cursors
         WHERE org_id = $1 AND factory_project_id = $2 AND binding_id = $3",
    )
    .bind(key.org_id)
    .bind(key.factory_project_id)
    .bind(key.binding_id)
    .fetch_optional(pool)
    .await?;
    Ok(cursor.map(
        |(last_message_created_at_ms, updated_at_ms)| ToolResultCursor {
            last_message_created_at_ms,
            updated_at_ms,
        },
    ))
}

pub async fn advance_tool_result_cursor(
    pool: &PgPool,
    key: ToolResultCursorKey<'_>,
    cursor: ToolResultCursor,
) -> Result<(), sqlx::Error> {
    if get_tool_result_cursor(pool, key)
        .await?
        .is_some_and(|current| {
            current.last_message_created_at_ms > cursor.last_message_created_at_ms
        })
    {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO factory_tool_result_cursors
             (binding_id, org_id, factory_project_id, last_message_created_at, updated_at)
         VALUES ($1, $2, $3, to_timestamp($4::float8 / 1000), to_timestamp($5::float8 / 1000))
         ON CONFLICT (binding_id) DO UPDATE SET
             org_id = EXCLUDED.org_id,
             factory_project_id = EXCLUDED.factory_project_id,
             last_message_created_at = EXCLUDED.last_message_created_at,
             updated_at = EXCLUDED.updated_at
         WHERE factory_tool_result_cursors.org_id <> EXCLUDED.org_id
            OR factory_tool_result_cursors.factory_project_id <> EXCLUDED.factory_project_id
            OR factory_tool_result_cursors.last_message_created_at <= EXCLUDED.last_message_created_at",
    )
    .bind(key.binding_id)
    .bind(key.org_id)
    .bind(key.factory_project_id)
    .bind(cursor.last_message_created_at_ms as f64)
    .bind(cursor.updated_at_ms as f64)
    .execute(pool)
    .await?;
    Ok(())
}
