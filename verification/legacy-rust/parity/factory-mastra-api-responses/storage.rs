use mastra_pg::mastra_memory::{MemoryError, NewMessage, append_turn_in};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{Create, Record, agent};

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Memory(#[from] MemoryError),
    #[error("Agent changed during response execution")]
    AgentChanged,
    #[error("Access denied: thread belongs to a different resource")]
    Denied,
    #[error("Stored Responses anchor is referenced by a later response")]
    Referenced,
}

pub(super) async fn save(
    pool: &PgPool,
    request: &Create<'_>,
    agent_version: &str,
    caller: &str,
    resource: Option<&str>,
    record: &Record,
) -> Result<(), Error> {
    let mut transaction = pool.begin().await?;
    check_agent_version(&mut transaction, request.agent_id, agent_version, caller, true).await?;
    let (Some(thread), Some(resource)) = (&record.thread, resource.or(record.thread.as_deref())) else {
        return Err(MemoryError::MessageScope.into());
    };
    sqlx::query(
        r#"INSERT INTO public.scarlett_threads
             (id, "resourceId", title, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,'',now() AT TIME ZONE 'UTC',now(),now() AT TIME ZONE 'UTC',now())"#,
    )
    .bind(thread)
    .bind(resource)
    .execute(&mut *transaction)
    .await?;
    let inputs = input_messages(request);
    let timestamps = timestamps(inputs.len())?;
    let mut messages = inputs.iter().zip(&timestamps).map(|((id, role, content), at)| NewMessage {
        id, thread_id: thread, resource_id: resource, role, content, created_at: Some(at),
    }).collect::<Vec<_>>();
    let content = record.content().to_string();
    messages.push(NewMessage {
        id: &record.id, thread_id: thread, resource_id: resource, role: "assistant", content: &content,
        created_at: timestamps.last().map(String::as_str),
    });
    append_turn_in(&mut transaction, &messages, None).await?;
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
    const VERSION: &str = r#"SELECT a."authorId", a.visibility FROM public.scarlett_agents a
        JOIN public.scarlett_agent_versions v ON v.id=a."activeVersionId" AND v."agentId"=a.id
        WHERE a.id=$1 AND a.status='published' AND v.id=$2"#;
    let sql = agent_query(VERSION, lock);
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(&sql)
        .bind(id).bind(version).fetch_optional(connection).await?;
    match row {
        Some((author, visibility)) if agent::visible(author.as_deref(), visibility.as_deref(), caller) => Ok(()),
        _ => Err(Error::AgentChanged),
    }
}

struct Anchor {
    record: Record,
    resource: Option<String>,
    content: String,
}

impl Anchor {
    fn check_owner(&self, resource: Option<&str>) -> Result<(), Error> {
        if let Some(resource) = resource
            && let Some(owner) = &self.resource
            && !owner.is_empty()
            && resource != owner.as_str()
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

async fn lookup(
    connection: &mut sqlx::PgConnection,
    id: &str,
    caller: &str,
    lock_agent: bool,
) -> Result<Option<Anchor>, sqlx::Error> {
    let row: Option<(String, Option<String>, String)> = sqlx::query_as(
        r#"SELECT t.id, t."resourceId", m.content
           FROM public.scarlett_messages m
           JOIN public.scarlett_threads t ON t.id=m.thread_id
               AND t."resourceId" IS NOT DISTINCT FROM m."resourceId"
           WHERE m.id=$1 AND m.role='assistant' AND octet_length(m.content)<=$2"#,
    )
    .bind(id)
    .bind(super::record::MAX_ANCHOR_BYTES)
    .fetch_optional(&mut *connection)
    .await?;
    let Some((thread, resource, content)) = row else { return Ok(None); };
    if super::super::factory_mastra_api_agent_generate::queue_reserved(&thread) {
        return Ok(None);
    }
    let Ok(decoded) = serde_json::from_str::<Value>(&content) else { return Ok(None); };
    let Some(record) = Record::from_anchor(id, thread, &decoded) else { return Ok(None); };
    if !visible_agent(connection, &record.metadata.agent_id, caller, lock_agent).await? {
        return Ok(None);
    }
    Ok(Some(Anchor { record, resource, content }))
}

async fn visible_agent(
    connection: &mut sqlx::PgConnection, agent: &str, caller: &str, lock: bool,
) -> Result<bool, sqlx::Error> {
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

pub(super) async fn get(
    pool: &PgPool, id: &str, caller: &str, resource: Option<&str>,
) -> Result<Option<Value>, Error> {
    let mut transaction = pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY").await?;
    let Some(anchor) = lookup(&mut transaction, id, caller, false).await? else { return Ok(None); };
    anchor.check_owner(resource)?;
    transaction.commit().await?;
    Ok(Some(anchor.record.public()))
}

pub(super) async fn delete(
    pool: &PgPool, id: &str, caller: &str, resource: Option<&str>,
) -> Result<Option<Value>, Error> {
    let mut transaction = pool.begin_with("BEGIN ISOLATION LEVEL READ COMMITTED").await?;
    let found = sqlx::query_scalar::<_, String>(
        r#"SELECT t.id FROM public.scarlett_threads t WHERE t.id=(
               SELECT m.thread_id FROM public.scarlett_messages m WHERE m.id=$1 AND m.role='assistant'
           ) FOR UPDATE"#,
    ).bind(id).fetch_optional(&mut *transaction).await?;
    let Some(thread) = found else { return Ok(None); };
    let Some(anchor) = lookup(&mut transaction, id, caller, true).await? else { return Ok(None); };
    anchor.check_owner(resource)?;
    if anchor.record.thread.as_deref() != Some(thread.as_str()) {
        return Ok(None);
    }
    let result = sqlx::query(
        r#"DELETE FROM public.scarlett_messages
           WHERE id=$1 AND thread_id=$2 AND "resourceId" IS NOT DISTINCT FROM $3
               AND role='assistant' AND content=$4"#,
    ).bind(id).bind(&thread).bind(anchor.resource.as_deref()).bind(&anchor.content).execute(&mut *transaction).await
        .map_err(|source| {
            if source.as_database_error().and_then(|database| database.constraint())
                == Some("scarlett_responses_anchor_referenced")
            {
                Error::Referenced
            } else {
                Error::Sql(source)
            }
        })?;
    transaction.commit().await?;
    Ok((result.rows_affected() == 1).then(|| json!({"id":id,"object":"response","deleted":true})))
}
