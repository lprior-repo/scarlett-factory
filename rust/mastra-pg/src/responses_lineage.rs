use sqlx::{Acquire, Postgres, Transaction};
use thiserror::Error;

use crate::mastra_memory::{MemoryError, NewMessage, append_turn_in};

#[derive(Debug, Error)]
pub enum LineageError {
    #[error("Invalid Responses turn scope or shape")]
    InvalidTurn,
    #[error("The stored Responses lineage changed or is incomplete")]
    Changed,
    #[error("The stored Responses turn exceeds the history budget")]
    HistoryLimit,
    #[error(transparent)]
    Transcript(#[from] MemoryError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredResponse {
    pub response_id: String,
    pub conversation_id: String,
    pub resource_id: String,
    pub agent_id: String,
    pub previous_response_id: Option<String>,
    pub content: String,
    incarnation: i64,
    previous_incarnation: Option<i64>,
    member_count: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct NewResponse<'a> {
    pub agent_id: &'a str,
    pub previous: Option<&'a StoredResponse>,
}

pub const HISTORY_BYTE_CAP: i64 = 16 * 1024 * 1024;
pub const HISTORY_DEPTH_CAP: i32 = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryMember {
    pub response_id: String,
    pub depth: i32,
    pub ordinal: i32,
    pub role: String,
    pub content: String,
}

macro_rules! chain_walk {
    () => {
        r#"WITH RECURSIVE chain AS (
    SELECT r.response_id, r.conversation_id, r.agent_id, r.incarnation,
           r.previous_response_id, r.previous_incarnation, r.member_count,
           0 AS depth,
           (SELECT COALESCE(SUM(octet_length(m.content)), 0)::bigint
              FROM public.mastra_response_members m
             WHERE m.response_id = r.response_id) AS turn_bytes
      FROM public.mastra_responses r
      JOIN public.mastra_threads t ON t.id = r.conversation_id
     WHERE r.response_id = $1 AND r.incarnation = $2 AND t."resourceId" = $3
    UNION ALL
    SELECT p.response_id, p.conversation_id, p.agent_id, p.incarnation,
           p.previous_response_id, p.previous_incarnation, p.member_count,
           c.depth + 1,
           (SELECT COALESCE(SUM(octet_length(m.content)), 0)::bigint
              FROM public.mastra_response_members m
             WHERE m.response_id = p.response_id)
      FROM chain c
      JOIN public.mastra_responses p
        ON p.response_id = c.previous_response_id
       AND p.incarnation = c.previous_incarnation
       AND p.conversation_id = c.conversation_id
       AND p.agent_id = c.agent_id
     WHERE c.depth < $4 * 2
)"#
    };
}

const BUDGET_SENTINEL: &str = concat!(
    chain_walk!(),
    r#", agg AS (
    SELECT count(*)::integer AS depth,
           COALESCE(sum(turn_bytes), 0)::bigint AS total_bytes,
           COALESCE(sum(member_count), 0)::bigint AS expected_members,
           max(depth) AS max_depth
      FROM chain
)
SELECT CASE
           WHEN agg.depth = 0 THEN 'missing'
           WHEN agg.depth > $4 THEN 'depth'
           WHEN agg.total_bytes > $5 THEN 'bytes'
           WHEN NOT (SELECT bool_and(c.previous_response_id IS NULL)
                       FROM chain c WHERE c.depth = agg.max_depth) THEN 'broken'
           WHEN NOT (SELECT bool_and(c.member_count = (SELECT count(*)
                       FROM public.mastra_response_members m
                      WHERE m.response_id = c.response_id))
                       FROM chain c) THEN 'members'
           ELSE 'ok'
       END AS sentinel,
       agg.depth, agg.total_bytes, agg.expected_members,
       (SELECT array_agg(c.response_id ORDER BY c.depth) FROM chain c) AS chain_ids
  FROM agg"#,
);

const HISTORY_CONTENT: &str = concat!(
    chain_walk!(),
    r#" SELECT c.response_id, c.depth, m.ordinal, m.role, m.content
      FROM chain c
      JOIN public.mastra_response_members m ON m.response_id = c.response_id
     ORDER BY c.depth DESC, m.ordinal ASC"#,
);

const LOCK_CHAIN_MEMBERS: &str = "SELECT m.message_id FROM public.mastra_response_members m
     WHERE m.response_id = ANY($1::text[]) FOR UPDATE";

const LOCKED_HISTORY_BYTES: &str = r#"SELECT COALESCE(sum(octet_length(m.content)), 0)::bigint, count(*)::bigint
       FROM public.mastra_response_members m
      WHERE m.response_id = ANY($1::text[])"#;
const FIND_CONVERSATION: &str =
    "SELECT conversation_id, incarnation FROM public.mastra_responses WHERE response_id = $1";
const LOCK_CONVERSATION: &str =
    r#"SELECT "resourceId" FROM public.mastra_threads WHERE id = $1 FOR UPDATE"#;
const LOCK_TURN: &str = "SELECT 1 FROM public.mastra_messages m
    JOIN public.mastra_response_members owned ON owned.message_id = m.id
    JOIN public.mastra_responses r ON r.response_id = owned.response_id
    WHERE r.response_id = $1 AND r.incarnation = $2 AND m.thread_id = r.conversation_id
    ORDER BY m.id FOR UPDATE OF m NOWAIT";

const READ: &str = r#"SELECT r.response_id, r.conversation_id, t."resourceId", r.agent_id,
    r.previous_response_id, m.content, r.incarnation, r.previous_incarnation, r.member_count
    FROM public.mastra_responses r
    JOIN public.mastra_threads t ON t.id = r.conversation_id
    JOIN public.mastra_response_members m ON m.message_id = r.response_id AND m.response_id = r.response_id
    WHERE r.response_id = $1"#;

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('mastra_responses_schema', 0))")
        .execute(&mut **tx)
        .await?;
    let (occupied, complete) = response_schema_state(tx).await?;
    if complete {
        return Ok(());
    }
    if occupied {
        return Err(sqlx::Error::Protocol(
            "partial mastra responses schema installation detected".to_owned(),
        ));
    }
    sqlx::query(
        "LOCK TABLE public.mastra_threads, public.mastra_messages IN SHARE ROW EXCLUSIVE MODE",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::Executor::execute(&mut **tx, include_str!("responses_lineage.sql")).await?;
    Ok(())
}

async fn response_schema_state(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(bool, bool), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT
            to_regclass('public.mastra_responses') IS NOT NULL
                OR to_regclass('public.mastra_response_members') IS NOT NULL
                OR to_regclass('public.mastra_responses_conversation_idx') IS NOT NULL
                OR to_regprocedure('public.mastra_retire_response_membership()') IS NOT NULL
                OR EXISTS (
                    SELECT 1 FROM pg_trigger
                    WHERE tgrelid = to_regclass('public.mastra_messages')
                      AND tgname = 'mastra_retire_response_membership'
                      AND NOT tgisinternal
                ),
            EXISTS (
                SELECT 1 FROM pg_class c
                JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE n.nspname = 'public' AND c.relname = 'mastra_responses' AND c.relkind = 'r'
            )
            AND EXISTS (
                SELECT 1 FROM pg_class c
                JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE n.nspname = 'public' AND c.relname = 'mastra_response_members' AND c.relkind = 'r'
            )
            AND EXISTS (
                SELECT 1 FROM pg_class idx
                JOIN pg_namespace n ON n.oid = idx.relnamespace
                JOIN pg_index i ON i.indexrelid = idx.oid
                WHERE n.nspname = 'public'
                  AND idx.relname = 'mastra_responses_conversation_idx'
                  AND idx.relkind = 'i'
                  AND i.indrelid = to_regclass('public.mastra_responses')
            )
            AND to_regprocedure('public.mastra_retire_response_membership()') IS NOT NULL
            AND EXISTS (
                SELECT 1 FROM pg_trigger t
                WHERE t.tgrelid = to_regclass('public.mastra_messages')
                  AND t.tgname = 'mastra_retire_response_membership'
                  AND t.tgfoid = to_regprocedure('public.mastra_retire_response_membership()')
                  AND NOT t.tgisinternal
                  AND t.tgenabled IN ('O', 'A')
            )"#,
    )
    .fetch_one(&mut **tx)
    .await
}

pub async fn get_in(
    tx: &mut Transaction<'_, Postgres>,
    response_id: &str,
) -> Result<Option<StoredResponse>, sqlx::Error> {
    let row = sqlx::query_as(READ)
        .bind(response_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.map(
        |(
            response_id,
            conversation_id,
            resource_id,
            agent_id,
            previous_response_id,
            content,
            incarnation,
            previous_incarnation,
            member_count,
        )| StoredResponse {
            response_id,
            conversation_id,
            resource_id,
            agent_id,
            previous_response_id,
            content,
            incarnation,
            previous_incarnation,
            member_count,
        },
    ))
}

pub async fn lock_in(
    tx: &mut Transaction<'_, Postgres>,
    response_id: &str,
) -> Result<Option<StoredResponse>, sqlx::Error> {
    let found = sqlx::query_as::<_, (String, i64)>(FIND_CONVERSATION)
        .bind(response_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some((conversation, incarnation)) = found else {
        return Ok(None);
    };
    lock_response(tx, response_id, &conversation, incarnation).await
}

async fn lock_response(
    tx: &mut Transaction<'_, Postgres>,
    response_id: &str,
    conversation: &str,
    incarnation: i64,
) -> Result<Option<StoredResponse>, sqlx::Error> {
    if lock_conversation(tx, conversation).await?.is_none() {
        return Ok(None);
    }
    lock_members(tx, response_id, incarnation).await?;
    Ok(get_in(tx, response_id)
        .await?
        .filter(|row| row.incarnation == incarnation))
}

async fn lock_members(
    tx: &mut Transaction<'_, Postgres>,
    response_id: &str,
    incarnation: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(LOCK_TURN)
        .bind(response_id)
        .bind(incarnation)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn lock_conversation(
    tx: &mut Transaction<'_, Postgres>,
    conversation: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(LOCK_CONVERSATION)
        .bind(conversation)
        .fetch_optional(&mut **tx)
        .await
}

pub async fn previous_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<Option<StoredResponse>, LineageError> {
    let (id, incarnation) = match (
        &response.previous_response_id,
        response.previous_incarnation,
    ) {
        (Some(id), Some(incarnation)) => (id, incarnation),
        (None, None) => return Ok(None),
        _ => return Err(LineageError::Changed),
    };
    let parent = get_in(tx, id).await?.filter(|parent| {
        parent.incarnation == incarnation
            && parent.conversation_id == response.conversation_id
            && parent.resource_id == response.resource_id
            && parent.agent_id == response.agent_id
    });
    Ok(Some(parent.ok_or(LineageError::Changed)?))
}

pub async fn turn_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    limit: u32,
) -> Result<Vec<(String, String)>, LineageError> {
    if i64::from(response.member_count) > i64::from(limit) {
        return Err(LineageError::HistoryLimit);
    }
    let rows = sqlx::query_as(
        r#"SELECT m.role, m.content FROM public.mastra_response_members m
           JOIN public.mastra_responses r USING (response_id)
           JOIN public.mastra_threads t ON t.id = r.conversation_id
           WHERE r.response_id = $1 AND r.incarnation = $2 AND t."resourceId" = $3
           ORDER BY m.ordinal LIMIT $4"#,
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.resource_id)
    .bind(i64::from(response.member_count) + 1)
    .fetch_all(&mut **tx)
    .await?;
    if i32::try_from(rows.len()).ok() != Some(response.member_count) {
        return Err(LineageError::Changed);
    }
    Ok(rows)
}

pub async fn history_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<Vec<HistoryMember>, LineageError> {
    if lock_conversation(tx, &response.conversation_id)
        .await?
        .as_deref()
        != Some(response.resource_id.as_str())
    {
        return Err(LineageError::Changed);
    }
    lock_members(tx, &response.response_id, response.incarnation).await?;
    let sentinel: (String, i32, i64, i64, Vec<String>) = sqlx::query_as(BUDGET_SENTINEL)
        .bind(&response.response_id)
        .bind(response.incarnation)
        .bind(&response.resource_id)
        .bind(HISTORY_DEPTH_CAP)
        .bind(HISTORY_BYTE_CAP)
        .fetch_one(&mut **tx)
        .await?;
    match sentinel.0.as_str() {
        "ok" => {}
        "depth" | "bytes" => return Err(LineageError::HistoryLimit),
        _ => return Err(LineageError::Changed),
    }
    sqlx::query(LOCK_CHAIN_MEMBERS)
        .bind(&sentinel.4)
        .execute(&mut **tx)
        .await?;
    let locked: (i64, i64) = sqlx::query_as(LOCKED_HISTORY_BYTES)
        .bind(&sentinel.4)
        .fetch_one(&mut **tx)
        .await?;
    if locked.0 > HISTORY_BYTE_CAP {
        return Err(LineageError::HistoryLimit);
    }
    let expected_members = usize::try_from(locked.1).map_err(|_| LineageError::Changed)?;
    let rows = sqlx::query_as::<_, (String, i32, i32, String, String)>(HISTORY_CONTENT)
        .bind(&response.response_id)
        .bind(response.incarnation)
        .bind(&response.resource_id)
        .bind(HISTORY_DEPTH_CAP)
        .fetch_all(&mut **tx)
        .await?;
    if rows.len() != expected_members {
        return Err(LineageError::Changed);
    }
    Ok(rows
        .into_iter()
        .map(
            |(response_id, depth, ordinal, role, content)| HistoryMember {
                response_id,
                depth,
                ordinal,
                role,
                content,
            },
        )
        .collect())
}

pub async fn append_in(
    tx: &mut Transaction<'_, Postgres>,
    new: NewResponse<'_>,
    messages: &[NewMessage<'_>],
) -> Result<(), LineageError> {
    let assistant = messages.last().ok_or(LineageError::InvalidTurn)?;
    let member_count = i32::try_from(messages.len()).map_err(|_| LineageError::InvalidTurn)?;
    if assistant.role != "assistant"
        || assistant.thread_id.is_empty()
        || assistant.resource_id.is_empty()
        || new.agent_id.is_empty()
        || messages.iter().any(|m| {
            m.id.is_empty()
                || m.thread_id != assistant.thread_id
                || m.resource_id != assistant.resource_id
                || !matches!(m.role, "assistant" | "user")
        })
    {
        return Err(LineageError::InvalidTurn);
    }
    let mut tx = tx.begin().await?;
    validate_scope(&mut tx, new, assistant).await?;
    append_turn_in(&mut tx, messages, None).await?;
    sqlx::query(
        "INSERT INTO public.mastra_responses
         (response_id, conversation_id, agent_id, previous_response_id, previous_incarnation, member_count)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(assistant.id)
    .bind(assistant.thread_id)
    .bind(new.agent_id)
    .bind(new.previous.map(|p| p.response_id.as_str()))
    .bind(new.previous.map(|p| p.incarnation))
    .bind(member_count)
    .execute(&mut *tx)
    .await?;
    insert_members(&mut tx, assistant, messages).await?;
    Ok(tx.commit().await?)
}

async fn validate_scope(
    tx: &mut Transaction<'_, Postgres>,
    new: NewResponse<'_>,
    assistant: &NewMessage<'_>,
) -> Result<(), LineageError> {
    if let Some(previous) = new.previous {
        if previous.conversation_id != assistant.thread_id
            || previous.resource_id != assistant.resource_id
            || previous.agent_id != new.agent_id
            || previous.response_id == assistant.id
        {
            return Err(LineageError::InvalidTurn);
        }
        check_turn_in(tx, previous).await?;
    } else if lock_conversation(tx, assistant.thread_id).await?.as_deref()
        != Some(assistant.resource_id)
    {
        return Err(LineageError::Changed);
    }
    Ok(())
}

pub async fn check_turn_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<(), LineageError> {
    lock_expected(tx, response).await?;
    let complete = sqlx::query_scalar::<_, bool>(
        "SELECT count(*) = $2::bigint FROM public.mastra_response_members WHERE response_id = $1",
    )
    .bind(&response.response_id)
    .bind(i64::from(response.member_count))
    .fetch_one(&mut **tx)
    .await?;
    if !complete {
        return Err(LineageError::Changed);
    }
    Ok(())
}

async fn lock_expected(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<(), LineageError> {
    let owner = lock_conversation(tx, &response.conversation_id).await?;
    if owner.as_deref() != Some(response.resource_id.as_str()) {
        return Err(LineageError::Changed);
    }
    lock_members(tx, &response.response_id, response.incarnation).await?;
    let current: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.mastra_responses
         WHERE response_id = $1 AND incarnation = $2 AND conversation_id = $3 AND agent_id = $4)",
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.conversation_id)
    .bind(&response.agent_id)
    .fetch_one(&mut **tx)
    .await?;
    if !current {
        return Err(LineageError::Changed);
    }
    Ok(())
}

async fn insert_members(
    tx: &mut Transaction<'_, Postgres>,
    assistant: &NewMessage<'_>,
    messages: &[NewMessage<'_>],
) -> Result<(), LineageError> {
    let ids: Vec<_> = messages.iter().map(|m| m.id).collect();
    let written = sqlx::query(
        r#"INSERT INTO public.mastra_response_members (message_id, response_id, ordinal, role, content)
           SELECT m.id, $1, members.ordinal::integer, m.role, m.content
           FROM unnest($2::text[]) WITH ORDINALITY members(id, ordinal)
           JOIN public.mastra_messages m USING (id)
           WHERE m.thread_id = $3 AND m."resourceId" = $4
             AND (m.id <> $1 OR m.role = 'assistant')"#,
    )
    .bind(assistant.id)
    .bind(ids)
    .bind(assistant.thread_id)
    .bind(assistant.resource_id)
    .execute(&mut **tx)
    .await?;
    if usize::try_from(written.rows_affected()).ok() != Some(messages.len()) {
        return Err(LineageError::Changed);
    }
    Ok(())
}

pub async fn delete_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<(), LineageError> {
    lock_expected(tx, response).await?;
    sqlx::query(
        "DELETE FROM public.mastra_messages m USING public.mastra_response_members owned
         WHERE owned.response_id = $1 AND owned.message_id = m.id AND m.thread_id = $2",
    )
    .bind(&response.response_id)
    .bind(&response.conversation_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
