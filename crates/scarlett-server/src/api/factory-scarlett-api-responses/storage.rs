use scarlett_runtime::pg::responses_lineage::{
    self, LineageError, NewResponse, StoredResponse, check_turn_in, content_in, get_in,
    previous_in, turn_in,
};
use scarlett_runtime::pg::scarlett_memory::{MemoryError, NewMessage};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::record::{MAX_ANCHOR_BYTES, take_text};
use super::{Create, Record, agent};

const MAX_HISTORY_MESSAGES: usize = 512;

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
    #[error("Access denied: thread belongs to a different resource")]
    Denied,
    #[error("Stored Responses anchor is referenced by a later response")]
    Referenced,
    #[error("Previous response does not match {0}")]
    Mismatch(&'static str),
}

pub(super) async fn history(
    pool: &PgPool,
    id: &str,
    caller: &str,
    request: &Create<'_>,
) -> Result<Option<(Vec<StoredResponse>, Vec<Value>)>, Error> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let Some(parent) = lookup(&mut tx, id, caller).await? else {
        return Ok(None);
    };
    if request
        .agent_id
        .is_some_and(|agent| agent != parent.agent_id)
    {
        return Err(Error::Mismatch("agent_id"));
    }
    if request
        .conversation_id
        .is_some_and(|thread| thread != parent.conversation_id)
    {
        return Err(Error::Mismatch("conversation_id"));
    }
    let input_bytes = request
        .messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .try_fold(0i64, |total, text| {
            total.checked_add(i64::try_from(text.len()).ok()?)
        })
        .ok_or(LineageError::HistoryLimit)?;
    let mut bytes = MAX_ANCHOR_BYTES
        .checked_sub(input_bytes)
        .filter(|bytes| *bytes >= 0)
        .ok_or(LineageError::HistoryLimit)?;
    let mut remaining = MAX_HISTORY_MESSAGES
        .checked_sub(request.messages.len())
        .ok_or(LineageError::HistoryLimit)?;
    let mut ancestors = Vec::new();
    let mut newest_first = Vec::new();
    let mut current = Some(parent);
    while let Some(row) = current {
        if remaining == 0 {
            return Err(LineageError::HistoryLimit.into());
        }
        let members = turn_in(&mut tx, &row, remaining, bytes).await?;
        remaining -= members.len();
        for (role, content) in members.into_iter().rev() {
            bytes -= i64::try_from(content.len()).map_err(|_| LineageError::HistoryLimit)?;
            let content = serde_json::from_str(&content)
                .ok()
                .and_then(take_text)
                .ok_or(LineageError::Changed)?;
            let message = Value::Object(serde_json::Map::from_iter([
                ("role".to_owned(), Value::String(role)),
                ("content".to_owned(), Value::String(content)),
            ]));
            newest_first.push(message);
        }
        current = previous_in(&mut tx, &row).await?;
        ancestors.push(row);
    }
    tx.commit().await?;
    newest_first.reverse();
    Ok(Some((ancestors, newest_first)))
}

pub(super) async fn save(
    pool: &PgPool,
    request: &Create<'_>,
    agent_id: &str,
    agent_version: &str,
    caller: &str,
    ancestors: &[StoredResponse],
    record: &Record,
) -> Result<(), Error> {
    let mut transaction = pool.begin().await?;
    let thread = record.thread.as_deref().ok_or(MemoryError::MessageScope)?;
    if ancestors.is_empty() {
        sqlx::query(
            r#"INSERT INTO public.scarlett_threads
                 (id, "resourceId", title, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
               VALUES ($1,$2,'',now() AT TIME ZONE 'UTC',now(),now() AT TIME ZONE 'UTC',now())"#,
        )
        .bind(thread)
        .bind(caller)
        .execute(&mut *transaction)
        .await?;
    } else {
        for ancestor in ancestors.iter().skip(1).rev() {
            check_turn_in(&mut transaction, ancestor).await?;
        }
    }
    let inputs = input_messages(request);
    let timestamps = timestamps(inputs.len())?;
    let mut messages = inputs
        .iter()
        .zip(&timestamps)
        .map(|((id, role, content), at)| NewMessage {
            id,
            thread_id: thread,
            resource_id: caller,
            role,
            content,
            created_at: Some(at),
        })
        .collect::<Vec<_>>();
    let content = record.content().to_string();
    messages.push(NewMessage {
        id: &record.id,
        thread_id: thread,
        resource_id: caller,
        role: "assistant",
        content: &content,
        created_at: timestamps.last().map(String::as_str),
    });
    let new = NewResponse {
        agent_id,
        previous: ancestors.first(),
    };
    responses_lineage::append_in(&mut transaction, new, &messages).await?;
    check_agent_version(&mut transaction, agent_id, agent_version, caller, true).await?;
    Ok(transaction.commit().await?)
}

fn timestamps(input_count: usize) -> Result<Vec<String>, MemoryError> {
    let now = chrono::Utc::now();
    (0..=input_count)
        .map(|index| {
            let delta = i64::try_from(input_count - index)
                .ok()
                .and_then(chrono::TimeDelta::try_milliseconds)
                .ok_or(MemoryError::MessageScope)?;
            let at = now
                .checked_sub_signed(delta)
                .ok_or(MemoryError::MessageScope)?;
            Ok(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        })
        .collect()
}

fn input_messages<'a>(request: &'a Create<'_>) -> Vec<(String, &'a str, String)> {
    request
        .messages
        .iter()
        .filter_map(|message| {
            let role = message["role"].as_str()?;
            if !matches!(role, "assistant" | "user") {
                return None;
            }
            Some((
                super::message_id(),
                role,
                super::text_content(message["content"].as_str()?).to_string(),
            ))
        })
        .collect()
}

pub(super) async fn check_agent(
    pool: &PgPool,
    id: &str,
    version: &str,
    caller: &str,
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
    if id == agent::CODE_AGENT {
        return if version == agent::CODE_AGENT_VERSION {
            Ok(())
        } else {
            Err(Error::AgentChanged)
        };
    }
    const VERSION: &str = r#"SELECT a."authorId", a.visibility FROM public.scarlett_agents a
        JOIN public.scarlett_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
        WHERE a.id=$1 AND a.status='published' AND v.id=$2"#;
    let sql = agent_query(VERSION, lock);
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(&sql)
        .bind(id)
        .bind(version)
        .fetch_optional(connection)
        .await?;
    match row {
        Some((author, visibility))
            if agent::visible(author.as_deref(), visibility.as_deref(), caller) =>
        {
            Ok(())
        }
        _ => Err(Error::AgentChanged),
    }
}

async fn lookup(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    caller: &str,
) -> Result<Option<StoredResponse>, Error> {
    let Some(row) = get_in(tx, id).await? else {
        return Ok(None);
    };
    if !visible_agent(tx, &row.agent_id, caller, false).await? {
        return Ok(None);
    }
    if caller != row.resource_id {
        return Err(Error::Denied);
    }
    Ok(Some(row))
}

async fn visible_agent(
    connection: &mut sqlx::PgConnection,
    agent: &str,
    caller: &str,
    lock: bool,
) -> Result<bool, sqlx::Error> {
    if agent == agent::CODE_AGENT {
        return Ok(true);
    }
    const VISIBLE: &str = r#"SELECT true FROM public.scarlett_agents a
        JOIN public.scarlett_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
        WHERE a.id=$1 AND a.status='published' AND
            (a."authorId" IS NULL OR a."authorId"=$2 OR a.visibility='public')"#;
    let sql = agent_query(VISIBLE, lock);
    Ok(sqlx::query_scalar::<_, bool>(&sql)
        .bind(agent)
        .bind(caller)
        .fetch_optional(connection)
        .await?
        .is_some())
}

fn agent_query(sql: &str, lock: bool) -> std::borrow::Cow<'_, str> {
    if lock {
        std::borrow::Cow::Owned(format!("{sql} FOR SHARE OF a, v"))
    } else {
        std::borrow::Cow::Borrowed(sql)
    }
}

pub(super) async fn get(pool: &PgPool, id: &str, caller: &str) -> Result<Option<Value>, Error> {
    let mut transaction = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let Some(row) = lookup(&mut transaction, id, caller).await? else {
        return Ok(None);
    };
    let content = content_in(&mut transaction, &row, MAX_ANCHOR_BYTES).await?;
    let record = serde_json::from_str(&content)
        .ok()
        .and_then(|content| Record::from_stored(row, content))
        .ok_or(LineageError::Changed)?;
    transaction.commit().await?;
    Ok(Some(record.public()))
}

pub(super) async fn delete(pool: &PgPool, id: &str, caller: &str) -> Result<Option<Value>, Error> {
    let mut transaction = pool.begin().await?;
    let Some(row) = lookup(&mut transaction, id, caller).await? else {
        return Ok(None);
    };
    responses_lineage::delete_in(&mut transaction, &row)
        .await
        .map_err(|source| {
            let referenced = matches!(&source, LineageError::Database(sql) if sql
                .as_database_error()
                .and_then(|database| database.constraint())
                == Some("scarlett_responses_anchor_referenced"));
            if referenced {
                Error::Referenced
            } else {
                Error::Lineage(source)
            }
        })?;
    if !visible_agent(&mut transaction, &row.agent_id, caller, true).await? {
        return Ok(None);
    }
    transaction.commit().await?;
    Ok(Some(json!({"id":id,"object":"response","deleted":true})))
}
