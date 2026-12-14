use crate::memory_messages::ORDER_KEY;
use crate::om_record::{GENERATION_ORDER, OM_TABLE};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::HashSet;

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("Thread {0} not found")]
    ThreadNotFound(String),
    #[error("Message ID is outside the permitted write scope")]
    MessageScope,
    #[error("memory storage query failed: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug)]
pub struct NewThread<'a> {
    pub id: &'a str,
    pub resource_id: &'a str,
    pub title: &'a str,
    pub metadata: &'a Value,
}

#[derive(Clone, Copy, Debug)]
pub struct NewMessage<'a> {
    pub id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub role: &'a str,
    pub content: &'a str,
    pub created_at: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

impl Order {
    const fn sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

pub async fn create_thread(
    pool: &PgPool,
    new: NewThread<'_>,
) -> Result<Option<Value>, MemoryError> {
    sqlx::query_scalar::<_, Value>(
        r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW())
           ON CONFLICT (id) DO UPDATE SET title=EXCLUDED.title, metadata=EXCLUDED.metadata, "updatedAt"=NOW(), "updatedAtZ"=NOW()
           WHERE mastra_threads."resourceId"=EXCLUDED."resourceId"
           RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#,
    )
    .bind(new.id)
    .bind(new.resource_id)
    .bind(new.title)
    .bind(new.metadata)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

pub async fn ensure_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<bool, MemoryError> {
    let inserted = sqlx::query(
        r#"INSERT INTO mastra_threads (id, "resourceId", title, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,'',NOW(),NOW(),NOW(),NOW()) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .execute(pool)
    .await?
    .rows_affected();
    if inserted != 0 {
        return Ok(true);
    }
    thread_exists(pool, thread_id, resource_id).await
}

pub async fn ensure_thread_with_metadata(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    metadata: &Value,
) -> Result<bool, MemoryError> {
    ensure_thread_inner(pool, thread_id, resource_id, metadata).await
}

pub async fn ensure_thread_with_metadata_in_transaction(
    connection: &mut sqlx::PgConnection,
    thread_id: &str,
    resource_id: &str,
    metadata: &Value,
) -> Result<bool, MemoryError> {
    let inserted = sqlx::query(
        r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,'',$3,NOW(),NOW(),NOW(),NOW()) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .bind(metadata)
    .execute(&mut *connection)
    .await?
    .rows_affected();
    if inserted != 0 {
        return Ok(true);
    }
    let exists = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $2)"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(&mut *connection)
    .await?;
    if exists {
        Ok(false)
    } else {
        Err(MemoryError::ThreadNotFound(thread_id.to_owned()))
    }
}

async fn ensure_thread_inner(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    metadata: &Value,
) -> Result<bool, MemoryError> {
    let mut tx = pool.begin().await?;
    let ensured =
        ensure_thread_with_metadata_in_transaction(&mut tx, thread_id, resource_id, metadata)
            .await?;
    tx.commit().await?;
    Ok(ensured)
}

pub async fn get_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<Option<Value>, MemoryError> {
    sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
           FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

pub async fn get_thread_resource_id(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Option<String>, MemoryError> {
    Ok(
        sqlx::query_scalar::<_, String>(r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#)
            .bind(thread_id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn thread_exists(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<bool, MemoryError> {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $2)"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

pub async fn save_messages(pool: &PgPool, messages: &[NewMessage<'_>]) -> Result<(), MemoryError> {
    let mut tx = pool.begin().await?;
    write_messages(&mut tx, messages, true, None).await?;
    Ok(tx.commit().await?)
}

pub async fn append_turn(
    pool: &PgPool,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<(), MemoryError> {
    let mut tx = pool.begin().await?;
    append_turn_in(&mut tx, messages, prior).await?;
    Ok(tx.commit().await?)
}

pub async fn append_turn_in(
    tx: &mut Transaction<'_, Postgres>,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<(), MemoryError> {
    let mut ids = HashSet::with_capacity(messages.len());
    if messages.iter().any(|m| !ids.insert(m.id)) {
        return Err(MemoryError::MessageScope);
    }
    write_messages(tx, messages, false, prior).await
}

async fn write_messages(
    tx: &mut Transaction<'_, Postgres>,
    messages: &[NewMessage<'_>],
    upsert: bool,
    prior: Option<&Value>,
) -> Result<(), MemoryError> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut threads: Vec<_> = messages
        .iter()
        .map(|message| (message.thread_id, message.resource_id))
        .collect();
    threads.sort_unstable();
    threads.dedup();
    for (thread_id, resource_id) in threads {
        let updated = sqlx::query(
            r#"UPDATE mastra_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1 AND "resourceId"=$2"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(MemoryError::ThreadNotFound(thread_id.to_owned()));
        }
    }
    for message in messages {
        if let Some(prior) = prior.filter(|p| p["id"] == message.id) {
            if message.role != "assistant"
                || prior["role"] != "assistant"
                || prior["threadId"] != message.thread_id
                || prior["resourceId"] != message.resource_id
            {
                return Err(MemoryError::MessageScope);
            }
            let saved = sqlx::query(
                r#"UPDATE mastra_messages SET content=$4
                   WHERE id=$1 AND thread_id=$2 AND "resourceId"=$3
                     AND role='assistant' AND content::jsonb=$5"#,
            )
            .bind(message.id)
            .bind(message.thread_id)
            .bind(message.resource_id)
            .bind(message.content)
            .bind(&prior["content"])
            .execute(&mut **tx)
            .await?;
            if saved.rows_affected() == 0 {
                return Err(MemoryError::MessageScope);
            }
            continue;
        }
        let saved = sqlx::query(
            r#"INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ($1,$2,$3,$4,
                   CASE WHEN $4 = 'signal' THEN COALESCE($3::text::json #>> '{metadata,signal,tagName}', 'v2')
                        WHEN $4 = 'assistant' AND $3::text::json #>> '{parts,0,type}' = 'data-om-observation-start' THEN 'text'
                        ELSE 'v2' END,
                   COALESCE($5::timestamptz,NOW()),COALESCE($5::timestamptz,NOW()),$6)
               ON CONFLICT (id) DO UPDATE SET content=EXCLUDED.content,role=EXCLUDED.role,type=EXCLUDED.type
               WHERE $7 AND mastra_messages.thread_id=EXCLUDED.thread_id AND mastra_messages."resourceId"=EXCLUDED."resourceId""#,
        )
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.created_at)
        .bind(message.resource_id)
        .bind(upsert)
        .execute(&mut **tx)
        .await?;
        if saved.rows_affected() == 0 {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

pub async fn count_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<i64, MemoryError> {
    sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

const SCOPED_MESSAGES: &str = r#"SELECT json_build_object('id', id, 'content', content::json, 'role', role, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'threadId', thread_id, 'resourceId', "resourceId", 'type', type) FROM mastra_messages WHERE thread_id = $1 AND "resourceId" = $2"#;

pub async fn list_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    offset: i64,
    limit: i64,
    order: Order,
) -> Result<Vec<Value>, MemoryError> {
    let direction = order.sql();
    let statement = format!(
        r#"{SCOPED_MESSAGES} ORDER BY "createdAt" {direction}, id {direction} LIMIT $3 OFFSET $4"#
    );
    let messages = sqlx::query_scalar(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;
    Ok(project_messages(messages))
}

pub async fn unobserved_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<Vec<Value>, MemoryError> {
    let statement = format!(
        r#"{SCOPED_MESSAGES}
        AND {ORDER_KEY} >= COALESCE((
            SELECT date_trunc('milliseconds', "lastObservedAtZ" AT TIME ZONE 'UTC') + interval '1 millisecond'
            FROM {OM_TABLE} WHERE "lookupKey" = $3 AND "resourceId" = $2
            ORDER BY {GENERATION_ORDER} LIMIT 1
        ), '-infinity'::timestamp)
        ORDER BY "createdAt", id"#
    );
    let messages = sqlx::query_scalar(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(crate::om_record::lookup_key(Some(thread_id), resource_id))
        .fetch_all(pool)
        .await?;
    Ok(project_messages(messages))
}

fn project_messages(mut messages: Vec<Value>) -> Vec<Value> {
    for message in &mut messages {
        if matches!(message["type"].as_str(), None | Some("v2"))
            && let Some(message) = message.as_object_mut()
        {
            message.shift_remove("type");
        }
    }
    messages
}
