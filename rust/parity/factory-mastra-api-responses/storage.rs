use mastra_pg::mastra_memory::{MemoryError, NewMessage};
use mastra_pg::responses_lineage::{
    LineageError, NewResponse, StoredResponse, append_in, get_in, lock_in, previous_in, turn_in,
    delete_in,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::{Create, Record, agent};

const MAX_HISTORY_MESSAGES: u32 = 128;
const MAX_HISTORY_BYTES: usize = 1_048_576;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Memory(#[from] MemoryError),
    #[error(transparent)]
    Lineage(#[from] LineageError),
    #[error("Agent changed during response execution")]
    AgentChanged,
    #[error("Access denied: response belongs to a different resource")]
    Denied,
}

pub(super) async fn save(
    pool: &PgPool,
    request: &Create<'_>,
    agent_version: &str,
    caller: &str,
    previous: Option<&StoredResponse>,
    record: &Record,
) -> Result<(), Error> {
    let Some(thread) = record.thread.as_deref() else {
        return Err(MemoryError::MessageScope.into());
    };
    let agent_id = request.agent_id.ok_or(MemoryError::MessageScope)?;
    let mut transaction = pool.begin().await?;
    check_agent_version(&mut transaction, agent_id, agent_version, caller, true).await?;
    if previous.is_none() {
        sqlx::query(
            r#"INSERT INTO public.mastra_threads
                 (id, "resourceId", title, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
               VALUES ($1,$2,'',now() AT TIME ZONE 'UTC',now(),now() AT TIME ZONE 'UTC',now())
               ON CONFLICT (id) DO NOTHING"#,
        )
        .bind(thread)
        .bind(caller)
        .execute(&mut *transaction)
        .await?;
    }
    let inputs = input_messages(request);
    let timestamps = timestamps(inputs.len())?;
    let mut messages = inputs.iter().zip(&timestamps).map(|((id, role, content), at)| NewMessage {
        id, thread_id: thread, resource_id: caller, role, content, created_at: Some(at),
    }).collect::<Vec<_>>();
    let content = record.content().to_string();
    messages.push(NewMessage {
        id: &record.id, thread_id: thread, resource_id: caller, role: "assistant", content: &content,
        created_at: timestamps.last().map(String::as_str),
    });
    append_in(
        &mut transaction,
        NewResponse { agent_id, previous },
        &messages,
    ).await?;
    Ok(transaction.commit().await?)
}

fn timestamps(input_count: usize) -> Result<Vec<String>, MemoryError> {
    let now = chrono::Utc::now();
    (0..=input_count).map(|index| {
        let delta = i64::try_from(input_count - index).ok()
            .and_then(chrono::TimeDelta::try_milliseconds).ok_or(MemoryError::MessageScope)?;
        let at = now.checked_sub_signed(delta).ok_or(MemoryError::MessageScope)?;
        Ok(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    }).collect()
}

fn input_messages<'a>(request: &'a Create<'_>) -> Vec<(String, &'a str, String)> {
    request.messages.iter().filter_map(|message| {
        let role = message["role"].as_str()?;
        if !matches!(role, "assistant" | "user") {
            return None;
        }
        Some((super::message_id(), role, super::text_content(message["content"].as_str()?).to_string()))
    }).collect()
}

pub(super) async fn check_agent(
    pool: &PgPool, id: &str, version: &str, caller: &str,
) -> Result<(), Error> {
    let mut connection = pool.acquire().await?;
    check_agent_version(&mut connection, id, version, caller, false).await
}

async fn check_agent_version(
    connection: &mut sqlx::PgConnection,
    id: &str,
    version: &str,
    caller: &str,
    lock: bool,
) -> Result<(), Error> {
    const VERSION: &str = r#"SELECT a."authorId", a.visibility FROM public.mastra_agents a
        JOIN public.mastra_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
        WHERE a.id=$1 AND a.status='published' AND v.id=$2"#;
    let sql = agent_query(VERSION, lock);
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(&sql)
        .bind(id).bind(version).fetch_optional(connection).await?;
    match row {
        Some((author, visibility)) if agent::visible(author.as_deref(), visibility.as_deref(), caller) => Ok(()),
        _ => Err(Error::AgentChanged),
    }
}

fn agent_query(sql: &str, lock: bool) -> std::borrow::Cow<'_, str> {
    if lock {
        std::borrow::Cow::Owned(format!("{sql} FOR SHARE OF a, v"))
    } else {
        std::borrow::Cow::Borrowed(sql)
    }
}

pub(super) async fn preflight_previous(
    pool: &PgPool,
    id: &str,
    caller: &str,
) -> Result<Option<(StoredResponse, Vec<Value>)>, Error> {
    let mut transaction = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY").await?;
    let Some(response) = get_in(&mut transaction, id).await? else {
        return Ok(None);
    };
    if response.resource_id != caller {
        return Err(Error::Denied);
    }
    if !visible_agent(&mut transaction, &response.agent_id, caller).await? {
        return Ok(None);
    }
    let history = hydrate_history(&mut transaction, &response).await?;
    transaction.commit().await?;
    Ok(Some((response, history)))
}

pub(super) async fn preflight_conversation(
    pool: &PgPool,
    id: &str,
    caller: &str,
) -> Result<Option<()>, Error> {
    let owner: Option<String> = sqlx::query_scalar(
        r#"SELECT "resourceId" FROM public.mastra_threads WHERE id=$1"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    match owner {
        None => Ok(None),
        Some(owner) if owner == caller => Ok(Some(())),
        Some(_) => Err(Error::Denied),
    }
}

async fn hydrate_history(
    tx: &mut Transaction<'_, Postgres>,
    response: &StoredResponse,
) -> Result<Vec<Value>, Error> {
    let mut turns = Vec::new();
    let mut current = Some(response.clone());
    let mut message_count = 0_u32;
    let mut content_bytes = 0_usize;
    while let Some(stored) = current {
        let remaining_messages = MAX_HISTORY_MESSAGES.checked_sub(message_count)
            .ok_or(LineageError::HistoryLimit)?;
        let remaining_bytes = MAX_HISTORY_BYTES.checked_sub(content_bytes)
            .ok_or(LineageError::HistoryLimit)?;
        let rows = turn_in(tx, &stored, remaining_messages, remaining_bytes).await?;
        message_count = message_count.checked_add(u32::try_from(rows.len()).map_err(|_| LineageError::HistoryLimit)?)
            .ok_or(LineageError::HistoryLimit)?;
        let mut turn = Vec::with_capacity(rows.len());
        for (role, content) in rows {
            content_bytes = content_bytes.checked_add(content.len()).filter(|bytes| *bytes <= MAX_HISTORY_BYTES)
                .ok_or(LineageError::HistoryLimit)?;
            let decoded: Value = serde_json::from_str(&content).map_err(|_| LineageError::Changed)?;
            let text = decoded.get("parts").and_then(Value::as_array)
                .and_then(|parts| match parts.as_slice() {
                    [part] if part["type"] == "text" => part["text"].as_str(),
                    _ => None,
                }).ok_or(LineageError::Changed)?;
            if !matches!(role.as_str(), "user" | "assistant") {
                return Err(LineageError::Changed.into());
            }
            turn.push(json!({"role":role,"content":text}));
        }
        turns.push(turn);
        current = previous_in(tx, &stored).await?;
    }
    let mut history = Vec::with_capacity(usize::try_from(message_count).map_err(|_| LineageError::HistoryLimit)?);
    for turn in turns.into_iter().rev() {
        history.extend(turn);
    }
    Ok(history)
}

async fn visible_agent(
    connection: &mut sqlx::PgConnection, agent: &str, caller: &str,
) -> Result<bool, sqlx::Error> {
    const VISIBLE: &str = r#"SELECT true FROM public.mastra_agents a
        JOIN public.mastra_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
        WHERE a.id=$1 AND a.status='published' AND
            (a."authorId" IS NULL OR a."authorId"=$2 OR a.visibility='public')"#;
    Ok(sqlx::query_scalar::<_, bool>(VISIBLE)
        .bind(agent)
        .bind(caller)
        .fetch_optional(connection)
        .await?
        .is_some())
}

pub(super) async fn get(
    pool: &PgPool, id: &str, caller: &str,
) -> Result<Option<Value>, Error> {
    let mut transaction = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY").await?;
    let Some(response) = get_in(&mut transaction, id).await? else { return Ok(None); };
    if response.resource_id != caller {
        return Err(Error::Denied);
    }
    if !visible_agent(&mut transaction, &response.agent_id, caller).await? {
        return Ok(None);
    }
    let members = turn_in(&mut transaction, &response, MAX_HISTORY_MESSAGES, MAX_HISTORY_BYTES).await?;
    let Some((role, content)) = members.last() else { return Ok(None); };
    if role != "assistant" {
        return Ok(None);
    }
    let Ok(decoded) = serde_json::from_str::<Value>(content) else { return Ok(None); };
    let Some(record) = Record::from_anchor(
        id,
        response.conversation_id.clone(),
        &response.agent_id,
        response.previous_response_id.as_deref(),
        &decoded,
    ) else { return Ok(None); };
    transaction.commit().await?;
    Ok(Some(record.public()))
}

pub(super) async fn delete(
    pool: &PgPool, id: &str, caller: &str,
) -> Result<Option<Value>, Error> {
    let mut transaction = pool.begin().await?;
    let Some(response) = lock_in(&mut transaction, id).await? else { return Ok(None); };
    if response.resource_id != caller {
        return Err(Error::Denied);
    }
    if !visible_agent(&mut transaction, &response.agent_id, caller).await? {
        return Ok(None);
    }
    delete_in(&mut transaction, &response).await?;
    transaction.commit().await?;
    Ok(Some(json!({"id":id,"object":"response","deleted":true})))
}
