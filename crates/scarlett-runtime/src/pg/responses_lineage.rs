use sqlx::{Acquire, Postgres, Transaction};
use thiserror::Error;

use crate::pg::scarlett_memory::{MemoryError, NewMessage, append_turn_in};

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
    incarnation: i64,
    previous_incarnation: Option<i64>,
    member_count: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct NewResponse<'a> {
    pub agent_id: &'a str,
    pub previous: Option<&'a StoredResponse>,
}

const FIND_CONVERSATION: &str =
    "SELECT conversation_id, incarnation FROM public.scarlett_responses WHERE response_id = $1";
const LOCK_CONVERSATION: &str =
    r#"SELECT "resourceId" FROM public.scarlett_threads WHERE id = $1 FOR UPDATE"#;
const LOCK_TURN: &str = "SELECT 1 FROM public.scarlett_messages m
    JOIN public.scarlett_response_members owned ON owned.message_id = m.id
    JOIN public.scarlett_responses r ON r.response_id = owned.response_id
    WHERE r.response_id = $1 AND r.incarnation = $2 AND m.thread_id = r.conversation_id
    ORDER BY m.id FOR UPDATE OF m NOWAIT";

const READ: &str = r#"SELECT r.response_id, r.conversation_id, t."resourceId", r.agent_id,
    r.previous_response_id, r.incarnation, r.previous_incarnation, r.member_count
    FROM public.scarlett_responses r
    JOIN public.scarlett_threads t ON t.id = r.conversation_id
    JOIN public.scarlett_response_members m ON m.message_id = r.response_id AND m.response_id = r.response_id
    WHERE r.response_id = $1"#;

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('scarlett_responses_schema', 0))")
        .execute(&mut **tx)
        .await?;
    sqlx::Executor::execute(&mut **tx, ANCHOR_SCHEMA).await?;
    let (occupied, complete) = response_schema_state(tx).await?;
    if complete {
        return Ok(());
    }
    if occupied {
        return Err(sqlx::Error::Protocol(
            "partial scarlett responses schema installation detected".to_owned(),
        ));
    }
    sqlx::query(
        "LOCK TABLE public.scarlett_threads, public.scarlett_messages IN SHARE ROW EXCLUSIVE MODE",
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
            to_regclass('public.scarlett_responses') IS NOT NULL
                OR to_regclass('public.scarlett_response_members') IS NOT NULL
                OR to_regclass('public.scarlett_responses_conversation_idx') IS NOT NULL
                OR to_regprocedure('public.scarlett_retire_response_membership()') IS NOT NULL
                OR EXISTS (
                    SELECT 1 FROM pg_trigger
                    WHERE tgrelid = to_regclass('public.scarlett_messages')
                      AND tgname = 'scarlett_retire_response_membership'
                      AND NOT tgisinternal
                ),
            EXISTS (
                SELECT 1 FROM pg_class c
                JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE n.nspname = 'public' AND c.relname = 'scarlett_responses' AND c.relkind = 'r'
            )
            AND EXISTS (
                SELECT 1 FROM pg_class c
                JOIN pg_namespace n ON n.oid = c.relnamespace
                WHERE n.nspname = 'public' AND c.relname = 'scarlett_response_members' AND c.relkind = 'r'
            )
            AND EXISTS (
                SELECT 1 FROM pg_class idx
                JOIN pg_namespace n ON n.oid = idx.relnamespace
                JOIN pg_index i ON i.indexrelid = idx.oid
                WHERE n.nspname = 'public'
                  AND idx.relname = 'scarlett_responses_conversation_idx'
                  AND idx.relkind = 'i'
                  AND i.indrelid = to_regclass('public.scarlett_responses')
            )
            AND to_regprocedure('public.scarlett_retire_response_membership()') IS NOT NULL
            AND EXISTS (
                SELECT 1 FROM pg_trigger t
                WHERE t.tgrelid = to_regclass('public.scarlett_messages')
                  AND t.tgname = 'scarlett_retire_response_membership'
                  AND t.tgfoid = to_regprocedure('public.scarlett_retire_response_membership()')
                  AND NOT t.tgisinternal
                  AND t.tgenabled IN ('O', 'A')
            )"#,
    )
    .fetch_one(&mut **tx)
    .await
}

type ResponseRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    i64,
    Option<i64>,
    i32,
);

fn from_row(row: ResponseRow) -> StoredResponse {
    let (
        response_id,
        conversation_id,
        resource_id,
        agent_id,
        previous_response_id,
        incarnation,
        previous_incarnation,
        member_count,
    ) = row;
    StoredResponse {
        response_id,
        conversation_id,
        resource_id,
        agent_id,
        previous_response_id,
        incarnation,
        previous_incarnation,
        member_count,
    }
}

pub async fn get_in(
    tx: &mut Transaction<'_, Postgres>,
    response_id: &str,
) -> Result<Option<StoredResponse>, sqlx::Error> {
    let row = sqlx::query_as::<_, ResponseRow>(READ)
        .bind(response_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.map(from_row))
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

pub async fn content_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    byte_limit: i64,
) -> Result<String, LineageError> {
    let content: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT CASE WHEN octet_length(m.content) <= $4::bigint THEN m.content END
           FROM public.scarlett_response_members m
           JOIN public.scarlett_responses r USING (response_id)
           JOIN public.scarlett_threads t ON t.id = r.conversation_id
           WHERE m.message_id = $1 AND r.response_id = $1
             AND r.incarnation = $2 AND t."resourceId" = $3"#,
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.resource_id)
    .bind(byte_limit)
    .fetch_optional(&mut **tx)
    .await?;
    content
        .ok_or(LineageError::Changed)?
        .ok_or(LineageError::HistoryLimit)
}

pub async fn turn_in(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    limit: usize,
    byte_limit: i64,
) -> Result<Vec<(String, String)>, LineageError> {
    let count = usize::try_from(response.member_count).map_err(|_| LineageError::Changed)?;
    if count > limit {
        return Err(LineageError::HistoryLimit);
    }
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"WITH turn AS (
               SELECT m.ordinal, m.role, m.content FROM public.scarlett_response_members m
               JOIN public.scarlett_responses r USING (response_id)
               JOIN public.scarlett_threads t ON t.id = r.conversation_id
               WHERE r.response_id = $1 AND r.incarnation = $2 AND t."resourceId" = $3
               ORDER BY m.ordinal LIMIT $4
           )
           SELECT role, CASE WHEN sum(octet_length(content)) OVER () <= $5 THEN content END
           FROM turn ORDER BY ordinal"#,
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.resource_id)
    .bind(i64::from(response.member_count) + 1)
    .bind(byte_limit)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != count {
        return Err(LineageError::Changed);
    }
    rows.into_iter()
        .map(|(role, content)| Ok((role, content.ok_or(LineageError::HistoryLimit)?)))
        .collect()
}

pub async fn append_in(
    tx: &mut Transaction<'_, Postgres>,
    new: NewResponse<'_>,
    messages: &[NewMessage<'_>],
) -> Result<(), LineageError> {
    append_validated(tx, new, messages, None).await
}

pub async fn append_for_project(
    tx: &mut Transaction<'_, Postgres>,
    new: NewResponse<'_>,
    messages: &[NewMessage<'_>],
    project_id: uuid::Uuid,
) -> Result<(), LineageError> {
    append_validated(tx, new, messages, Some(project_id)).await
}

async fn append_validated(
    tx: &mut Transaction<'_, Postgres>,
    new: NewResponse<'_>,
    messages: &[NewMessage<'_>],
    project_id: Option<uuid::Uuid>,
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
    match project_id {
        Some(project_id) => {
            validate_scope_for_project(&mut tx, new, assistant, project_id).await?;
        }
        None => validate_scope(&mut tx, new, assistant).await?,
    }
    append_turn_in(&mut tx, messages, None).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_responses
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
        "SELECT count(*) = $2::bigint FROM public.scarlett_response_members WHERE response_id = $1",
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
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_responses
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
        r#"INSERT INTO public.scarlett_response_members (message_id, response_id, ordinal, role, content)
           SELECT m.id, $1, members.ordinal::integer, m.role, m.content
           FROM unnest($2::text[]) WITH ORDINALITY members(id, ordinal)
           JOIN public.scarlett_messages m USING (id)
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
    delete_messages(tx, response).await
}

const READ_FOR_PROJECT: &str = r#"SELECT r.response_id, r.conversation_id, t."resourceId", r.agent_id,
    r.previous_response_id, r.incarnation, r.previous_incarnation, r.member_count
    FROM public.scarlett_responses r
    JOIN public.scarlett_threads t ON t.id = r.conversation_id
    JOIN public.scarlett_response_members m ON m.message_id = r.response_id AND m.response_id = r.response_id
    WHERE r.response_id = $1 AND t.project_id = $2"#;

pub async fn get_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response_id: &str,
    project_id: uuid::Uuid,
) -> Result<Option<StoredResponse>, sqlx::Error> {
    let row = sqlx::query_as::<_, ResponseRow>(READ_FOR_PROJECT)
        .bind(response_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.map(from_row))
}

pub async fn previous_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    project_id: uuid::Uuid,
) -> Result<Option<StoredResponse>, LineageError> {
    let (id, incarnation) = match (
        &response.previous_response_id,
        response.previous_incarnation,
    ) {
        (Some(id), Some(incarnation)) => (id, incarnation),
        (None, None) => return Ok(None),
        _ => return Err(LineageError::Changed),
    };
    let parent = get_for_project(tx, id, project_id).await?.filter(|parent| {
        parent.incarnation == incarnation
            && parent.conversation_id == response.conversation_id
            && parent.resource_id == response.resource_id
            && parent.agent_id == response.agent_id
    });
    Ok(Some(parent.ok_or(LineageError::Changed)?))
}

pub async fn content_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    byte_limit: i64,
    project_id: uuid::Uuid,
) -> Result<String, LineageError> {
    let content: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT CASE WHEN octet_length(m.content) <= $4::bigint THEN m.content END
           FROM public.scarlett_response_members m
           JOIN public.scarlett_responses r USING (response_id)
           JOIN public.scarlett_threads t ON t.id = r.conversation_id
           WHERE m.message_id = $1 AND r.response_id = $1
             AND r.incarnation = $2 AND t."resourceId" = $3 AND t.project_id = $5"#,
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.resource_id)
    .bind(byte_limit)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    content
        .ok_or(LineageError::Changed)?
        .ok_or(LineageError::HistoryLimit)
}

pub async fn turn_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    limit: usize,
    byte_limit: i64,
    project_id: uuid::Uuid,
) -> Result<Vec<(String, String)>, LineageError> {
    let count = usize::try_from(response.member_count).map_err(|_| LineageError::Changed)?;
    if count > limit {
        return Err(LineageError::HistoryLimit);
    }
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"WITH turn AS (
               SELECT m.ordinal, m.role, m.content FROM public.scarlett_response_members m
               JOIN public.scarlett_responses r USING (response_id)
               JOIN public.scarlett_threads t ON t.id = r.conversation_id
               WHERE r.response_id = $1 AND r.incarnation = $2 AND t."resourceId" = $3
                 AND t.project_id = $6
               ORDER BY m.ordinal LIMIT $4
           )
           SELECT role, CASE WHEN sum(octet_length(content)) OVER () <= $5 THEN content END
           FROM turn ORDER BY ordinal"#,
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.resource_id)
    .bind(i64::from(response.member_count) + 1)
    .bind(byte_limit)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != count {
        return Err(LineageError::Changed);
    }
    rows.into_iter()
        .map(|(role, content)| Ok((role, content.ok_or(LineageError::HistoryLimit)?)))
        .collect()
}

pub async fn check_turn_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    project_id: uuid::Uuid,
) -> Result<(), LineageError> {
    lock_expected_for_project(tx, response, project_id).await?;
    let complete = sqlx::query_scalar::<_, bool>(
        "SELECT count(*) = $2::bigint FROM public.scarlett_response_members WHERE response_id = $1",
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

pub async fn delete_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    project_id: uuid::Uuid,
) -> Result<(), LineageError> {
    lock_expected_for_project(tx, response, project_id).await?;
    delete_messages(tx, response).await
}

async fn delete_messages(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<(), LineageError> {
    sqlx::query("DELETE FROM public.scarlett_messages WHERE id = $1 AND thread_id = $2")
        .bind(&response.response_id)
        .bind(&response.conversation_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn lock_conversation_for_project(
    tx: &mut Transaction<'_, Postgres>,
    conversation: &str,
    project_id: uuid::Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "resourceId" FROM public.scarlett_threads WHERE id = $1 AND project_id = $2 FOR UPDATE"#,
    )
    .bind(conversation)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await
}

async fn validate_scope_for_project(
    tx: &mut Transaction<'_, Postgres>,
    new: NewResponse<'_>,
    assistant: &NewMessage<'_>,
    project_id: uuid::Uuid,
) -> Result<(), LineageError> {
    if let Some(previous) = new.previous {
        if previous.conversation_id != assistant.thread_id
            || previous.resource_id != assistant.resource_id
            || previous.agent_id != new.agent_id
            || previous.response_id == assistant.id
        {
            return Err(LineageError::InvalidTurn);
        }
        check_turn_for_project(tx, previous, project_id).await?;
    } else if lock_conversation_for_project(tx, assistant.thread_id, project_id)
        .await?
        .as_deref()
        != Some(assistant.resource_id)
    {
        return Err(LineageError::Changed);
    }
    Ok(())
}

async fn lock_expected_for_project(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
    project_id: uuid::Uuid,
) -> Result<(), LineageError> {
    let owner = lock_conversation_for_project(tx, &response.conversation_id, project_id).await?;
    if owner.as_deref() != Some(response.resource_id.as_str()) {
        return Err(LineageError::Changed);
    }
    lock_members(tx, &response.response_id, response.incarnation).await?;
    let current: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_responses r
         JOIN public.scarlett_threads t ON t.id = r.conversation_id
         WHERE r.response_id = $1 AND r.incarnation = $2 AND r.conversation_id = $3
           AND r.agent_id = $4 AND t.project_id = $5)",
    )
    .bind(&response.response_id)
    .bind(response.incarnation)
    .bind(&response.conversation_id)
    .bind(&response.agent_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await?;
    if !current {
        return Err(LineageError::Changed);
    }
    Ok(())
}
pub const ANCHOR_SCHEMA: &str = r#"
CREATE OR REPLACE FUNCTION public.scarlett_responses_is_anchor(
    message_id text, message_role text, message_content text
) RETURNS boolean
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE body jsonb;
BEGIN
    IF message_role IS DISTINCT FROM 'assistant'
        OR left(message_id, 4) <> 'msg_'
        OR message_id !~ '^msg_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
    THEN
        RETURN false;
    END IF;
    body := message_content::jsonb;
    RETURN body->>'format' = '2'
        AND body#>>'{metadata,scarlett,response,store}' = 'true'
        AND body#>'{metadata,scarlett,response,messageIds}' = jsonb_build_array(message_id)
        AND body#>>'{metadata,scarlett,response,outputItems,0,id}' = message_id;
EXCEPTION WHEN invalid_text_representation THEN
    RETURN false;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_parent(message_content text)
RETURNS text
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE body jsonb;
BEGIN
    body := message_content::jsonb;
    RETURN body#>>'{metadata,scarlett,response,parentResponseId}';
EXCEPTION WHEN invalid_text_representation THEN
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_message_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE parent_id text;
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF OLD.thread_id IS DISTINCT FROM NEW.thread_id THEN
            PERFORM 1 FROM public.scarlett_threads
            WHERE id IN (OLD.thread_id, NEW.thread_id)
            ORDER BY id
            FOR UPDATE NOWAIT;
            IF EXISTS (
                SELECT 1 FROM public.scarlett_messages anchor
                WHERE anchor.thread_id = OLD.thread_id
                    AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
                    AND EXISTS (
                        SELECT 1 FROM public.scarlett_messages child
                        WHERE child.thread_id = OLD.thread_id AND child.id <> anchor.id
                            AND public.scarlett_responses_is_anchor(child.id, child.role, child.content)
                            AND public.scarlett_responses_parent(child.content) = anchor.id
                    )
            ) THEN
                RAISE EXCEPTION 'Message update would separate a stored Responses parent from a child'
                    USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_referenced';
            END IF;
        END IF;
        IF public.scarlett_responses_is_anchor(OLD.id, OLD.role, OLD.content)
            OR public.scarlett_responses_is_anchor(NEW.id, NEW.role, NEW.content)
        THEN
            RAISE EXCEPTION 'Stored Responses anchors cannot be rewritten or created by updating a message'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_immutable';
        END IF;
    END IF;

    IF TG_OP = 'DELETE' THEN
        IF current_setting('scarlett.responses_deleting_thread_id', true) = OLD.thread_id THEN
            RETURN OLD;
        END IF;
        IF public.scarlett_responses_is_anchor(OLD.id, OLD.role, OLD.content) THEN
            PERFORM 1 FROM public.scarlett_threads WHERE id = OLD.thread_id FOR UPDATE;
            IF EXISTS (
                SELECT 1 FROM public.scarlett_messages child
                WHERE child.thread_id = OLD.thread_id AND child.id <> OLD.id
                    AND public.scarlett_responses_is_anchor(child.id, child.role, child.content)
                    AND public.scarlett_responses_parent(child.content) = OLD.id
            ) THEN
                RAISE EXCEPTION 'Stored Responses anchor is referenced by a later response'
                    USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_referenced';
            END IF;
        END IF;
        RETURN OLD;
    END IF;

    IF public.scarlett_responses_is_anchor(NEW.id, NEW.role, NEW.content) THEN
        PERFORM 1 FROM public.scarlett_threads
        WHERE id = NEW.thread_id AND "resourceId" IS NOT DISTINCT FROM NEW."resourceId"
        FOR UPDATE;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'Stored Responses anchor requires an existing thread in the same resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_scope';
        END IF;
        parent_id := public.scarlett_responses_parent(NEW.content);
        IF parent_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM public.scarlett_messages parent
            WHERE parent.id = parent_id AND parent.thread_id = NEW.thread_id
                AND parent."resourceId" IS NOT DISTINCT FROM NEW."resourceId"
                AND public.scarlett_responses_is_anchor(parent.id, parent.role, parent.content)
        ) THEN
            RAISE EXCEPTION 'Stored Responses parent must be an anchor in the same thread and resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_parent_scope';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_truncate_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM public.scarlett_messages anchor
        WHERE public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
    ) THEN
        RAISE EXCEPTION 'Stored Responses anchors cannot be truncated'
            USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_truncate';
    END IF;
    RETURN NULL;
END;
$$;

CREATE OR REPLACE FUNCTION public.scarlett_responses_thread_guard()
RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE previous_deleting_thread text;
BEGIN
    IF TG_OP = 'DELETE' THEN
        PERFORM 1 FROM public.scarlett_threads WHERE id = OLD.id FOR UPDATE;
        IF EXISTS (
            SELECT 1 FROM public.scarlett_messages anchor
            WHERE anchor.thread_id = OLD.id
                AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
                AND EXISTS (
                    SELECT 1 FROM public.scarlett_messages child
                    WHERE child.thread_id = OLD.id AND child.id <> anchor.id
                        AND public.scarlett_responses_is_anchor(child.id, child.role, child.content)
                        AND public.scarlett_responses_parent(child.content) = anchor.id
                )
        ) THEN
            RAISE EXCEPTION 'Threads containing referenced stored Responses anchors cannot be deleted'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_thread_referenced';
        END IF;
        previous_deleting_thread := current_setting('scarlett.responses_deleting_thread_id', true);
        PERFORM set_config('scarlett.responses_deleting_thread_id', OLD.id, true);
        DELETE FROM public.scarlett_messages WHERE thread_id = OLD.id;
        PERFORM set_config('scarlett.responses_deleting_thread_id', COALESCE(previous_deleting_thread, ''), true);
        RETURN OLD;
    END IF;
    IF TG_OP = 'TRUNCATE' THEN
        IF EXISTS (
            SELECT 1 FROM public.scarlett_messages anchor
            WHERE public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
        ) THEN
            RAISE EXCEPTION 'Threads with stored Responses anchors cannot be truncated'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_anchor_truncate';
        END IF;
        RETURN NULL;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD."resourceId" IS DISTINCT FROM NEW."resourceId" AND EXISTS (
            SELECT 1 FROM public.scarlett_messages anchor
            WHERE anchor.thread_id = OLD.id
                AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
        ) THEN
            RAISE EXCEPTION 'Threads containing stored Responses anchors cannot change resource scope'
                USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_thread_scope_immutable';
        END IF;
        RETURN NEW;
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.scarlett_messages anchor
        WHERE anchor.thread_id = OLD.id
            AND public.scarlett_responses_is_anchor(anchor.id, anchor.role, anchor.content)
            AND EXISTS (
                SELECT 1 FROM public.scarlett_messages child
                WHERE child.thread_id = OLD.id AND child.id <> anchor.id
                    AND public.scarlett_responses_is_anchor(child.id, child.role, child.content)
                    AND public.scarlett_responses_parent(child.content) = anchor.id
            )
    ) THEN
        RAISE EXCEPTION 'Threads containing referenced stored Responses anchors cannot be deleted'
            USING ERRCODE = 'P0001', CONSTRAINT = 'scarlett_responses_thread_referenced';
    END IF;
    RETURN OLD;
END;
$$;

DO $install$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_messages'::regclass
            AND tgname = 'scarlett_responses_message_guard'
            AND tgfoid = 'public.scarlett_responses_message_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 31
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_message_guard ON public.scarlett_messages;
        CREATE TRIGGER scarlett_responses_message_guard
            BEFORE INSERT OR UPDATE OR DELETE ON public.scarlett_messages
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_responses_message_guard();
        ALTER TABLE public.scarlett_messages ENABLE ALWAYS TRIGGER scarlett_responses_message_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_threads'::regclass
            AND tgname = 'scarlett_responses_thread_transfer_guard'
            AND tgfoid = 'public.scarlett_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 19
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_thread_transfer_guard ON public.scarlett_threads;
        CREATE TRIGGER scarlett_responses_thread_transfer_guard
            BEFORE UPDATE OF "resourceId" ON public.scarlett_threads
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_responses_thread_guard();
        ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_responses_thread_transfer_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_threads'::regclass
            AND tgname = 'scarlett_responses_thread_delete_guard'
            AND tgfoid = 'public.scarlett_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 11
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_thread_delete_guard ON public.scarlett_threads;
        CREATE TRIGGER scarlett_responses_thread_delete_guard
            BEFORE DELETE ON public.scarlett_threads
            FOR EACH ROW EXECUTE FUNCTION public.scarlett_responses_thread_guard();
        ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_responses_thread_delete_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_threads'::regclass
            AND tgname = 'scarlett_responses_thread_truncate_guard'
            AND tgfoid = 'public.scarlett_responses_thread_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 34
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_thread_truncate_guard ON public.scarlett_threads;
        CREATE TRIGGER scarlett_responses_thread_truncate_guard
            BEFORE TRUNCATE ON public.scarlett_threads
            FOR EACH STATEMENT EXECUTE FUNCTION public.scarlett_responses_thread_guard();
        ALTER TABLE public.scarlett_threads ENABLE ALWAYS TRIGGER scarlett_responses_thread_truncate_guard;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_trigger
        WHERE tgrelid = 'public.scarlett_messages'::regclass
            AND tgname = 'scarlett_responses_message_truncate_guard'
            AND tgfoid = 'public.scarlett_responses_truncate_guard()'::regprocedure
            AND NOT tgisinternal AND tgenabled = 'A' AND tgtype = 34
    ) THEN
        DROP TRIGGER IF EXISTS scarlett_responses_message_truncate_guard ON public.scarlett_messages;
        CREATE TRIGGER scarlett_responses_message_truncate_guard
            BEFORE TRUNCATE ON public.scarlett_messages
            FOR EACH STATEMENT EXECUTE FUNCTION public.scarlett_responses_truncate_guard();
        ALTER TABLE public.scarlett_messages ENABLE ALWAYS TRIGGER scarlett_responses_message_truncate_guard;
    END IF;

END;
$install$;
"#;
