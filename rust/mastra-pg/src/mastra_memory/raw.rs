//! Raw `/api/memory/save-messages` and `/api/memory/messages/delete` mutations.
//!
//! Contract: freeze the discovered message targets before locking parents,
//! revalidate destination and source scope after the parent locks, lock child
//! tuples in stable order, then write only the verified plan in one
//! READ COMMITTED transaction. Discovery-absent saves are insert-only;
//! delete uses the discovered tuples as its predicate, never a bare ID list.

use crate::mastra_memory::{MemoryError, NewMessage};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::HashMap;

type Discovered = (String, String, Option<String>);

const BEGIN_READ_COMMITTED: &str = "SET TRANSACTION ISOLATION LEVEL READ COMMITTED";

const DISCOVER_MESSAGES: &str =
    r#"SELECT id, thread_id, "resourceId" FROM mastra_messages WHERE id = ANY($1)"#;

const LOCK_THREAD: &str =
    r#"SELECT id, "resourceId" FROM mastra_threads WHERE id = $1 FOR UPDATE"#;

const LOCK_MESSAGE_TUPLE: &str = r#"SELECT id FROM mastra_messages WHERE id = $1 AND thread_id = $2 AND "resourceId" IS NOT DISTINCT FROM $3 FOR UPDATE"#;

const DELETE_MESSAGE_TUPLE: &str =
    r#"DELETE FROM mastra_messages WHERE id = $1 AND thread_id = $2 AND "resourceId" IS NOT DISTINCT FROM $3"#;

const BUMP_THREAD: &str =
    r#"UPDATE mastra_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1"#;

const INSERT_MESSAGE: &str = concat!(
    "INSERT INTO mastra_messages (id, thread_id, content, role, type, \"createdAt\", \"createdAtZ\", \"resourceId\") ",
    "VALUES ($1,$2,$3,$4,",
    "CASE WHEN $4 = 'signal' THEN COALESCE($3::text::json #>> '{metadata,signal,tagName}', 'v2') ",
    "WHEN $4 = 'assistant' AND $3::text::json #>> '{parts,0,type}' = 'data-om-observation-start' THEN 'text' ",
    "ELSE 'v2' END, COALESCE($5::timestamptz,NOW()) AT TIME ZONE 'UTC',COALESCE($5::timestamptz,NOW()),$6) ",
    "ON CONFLICT (id) DO NOTHING",
);

const UPDATE_MESSAGE: &str = concat!(
    "UPDATE mastra_messages SET content=$3, role=$4, type=",
    "CASE WHEN $4 = 'signal' THEN COALESCE($3::text::json #>> '{metadata,signal,tagName}', 'v2') ",
    "WHEN $4 = 'assistant' AND $3::text::json #>> '{parts,0,type}' = 'data-om-observation-start' THEN 'text' ",
    "ELSE 'v2' END ",
    " WHERE id=$1 AND thread_id=$2 AND \"resourceId\" IS NOT DISTINCT FROM $5",
);

pub async fn save_messages(pool: &PgPool, messages: &[NewMessage<'_>]) -> Result<(), MemoryError> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    sqlx::query(BEGIN_READ_COMMITTED).execute(&mut *tx).await?;
    save_in_tx(&mut tx, messages).await?;
    tx.commit().await.map_err(Into::into)
}

pub async fn delete_messages(pool: &PgPool, ids: &[String]) -> Result<(), MemoryError> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    sqlx::query(BEGIN_READ_COMMITTED).execute(&mut *tx).await?;
    delete_in_tx(&mut tx, ids).await?;
    tx.commit().await.map_err(Into::into)
}

async fn save_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    messages: &[NewMessage<'_>],
) -> Result<(), MemoryError> {
    let mut requested: Vec<String> = messages.iter().map(|m| m.id.to_owned()).collect();
    requested.sort_unstable();
    requested.dedup();
    let discovered = discover_messages(tx, &requested).await?;
    let parents = save_parent_threads(messages, &discovered);
    let locked = lock_threads(tx, &parents).await?;
    let destinations = revalidate_destinations(&locked, messages)?;
    revalidate_sources(tx, &discovered, &locked).await?;
    verify_sources_match_destinations(messages, &discovered)?;
    bump_threads(tx, &destinations).await?;
    write_verified_plan(tx, messages, &discovered).await
}

async fn delete_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[String],
) -> Result<(), MemoryError> {
    let mut distinct: Vec<String> = ids.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    let discovered = discover_messages(tx, &distinct).await?;
    if discovered.is_empty() {
        return Ok(());
    }
    let mut parents: Vec<String> = discovered.values().map(|discovered| discovered.1.clone()).collect();
    parents.sort_unstable();
    parents.dedup();
    let locked = lock_threads(tx, &parents).await?;
    let mut ordered: Vec<&String> = discovered.keys().collect();
    ordered.sort_unstable();
    for id in ordered {
        let Some((_id, thread_id, resource)) = discovered.get(id) else {
            return Err(MemoryError::MessageScope);
        };
        match locked.get(thread_id.as_str()) {
            Some(parent_resource) if parent_resource.as_deref() == resource.as_deref() => {}
            _ => return Err(MemoryError::MessageScope),
        }
        let locked_tuple = sqlx::query(LOCK_MESSAGE_TUPLE)
            .bind(id)
            .bind(thread_id)
            .bind(resource.as_deref())
            .fetch_optional(&mut **tx)
            .await?;
        if locked_tuple.is_none() {
            return Err(MemoryError::MessageScope);
        }
        let deleted = sqlx::query(DELETE_MESSAGE_TUPLE)
            .bind(id)
            .bind(thread_id)
            .bind(resource.as_deref())
            .execute(&mut **tx)
            .await?;
        if deleted.rows_affected() != 1 {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

fn save_parent_threads(
    messages: &[NewMessage<'_>],
    discovered: &HashMap<String, Discovered>,
) -> Vec<String> {
    let mut parents: Vec<String> = messages
        .iter()
        .map(|message| message.thread_id.to_owned())
        .chain(discovered.values().map(|discovered| discovered.1.clone()))
        .collect();
    parents.sort_unstable();
    parents.dedup();
    parents
}

async fn discover_messages(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[String],
) -> Result<HashMap<String, Discovered>, MemoryError> {
    let rows = sqlx::query_as::<_, Discovered>(DISCOVER_MESSAGES)
        .bind(ids)
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.0.clone(), row))
        .collect())
}

async fn lock_threads(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[String],
) -> Result<HashMap<String, Option<String>>, MemoryError> {
    let mut locked = HashMap::with_capacity(ids.len());
    for thread_id in ids {
        let row = sqlx::query(LOCK_THREAD)
            .bind(thread_id)
            .fetch_optional(&mut **tx)
            .await?;
        let resource = match row {
            Some(row) => row.try_get::<Option<String>, _>("resourceId")?,
            None => None,
        };
        locked.insert(thread_id.clone(), resource);
    }
    Ok(locked)
}

fn revalidate_destinations<'a>(
    locked: &HashMap<String, Option<String>>,
    messages: &'a [NewMessage<'a>],
) -> Result<Vec<(&'a str, &'a str)>, MemoryError> {
    let mut destinations: Vec<(&str, &str)> = messages
        .iter()
        .map(|message| (message.thread_id, message.resource_id))
        .collect();
    destinations.sort_unstable();
    destinations.dedup();
    for (thread_id, resource_id) in &destinations {
        match locked.get(*thread_id) {
            Some(Some(resource)) if resource == resource_id => {}
            _ => return Err(MemoryError::ThreadNotFound((*thread_id).to_owned())),
        }
    }
    Ok(destinations)
}

async fn revalidate_sources(
    tx: &mut Transaction<'_, Postgres>,
    discovered: &HashMap<String, Discovered>,
    locked: &HashMap<String, Option<String>>,
) -> Result<(), MemoryError> {
    let mut ids: Vec<&String> = discovered.keys().collect();
    ids.sort_unstable();
    for id in ids {
        let Some((_id, thread_id, resource)) = discovered.get(id) else {
            return Err(MemoryError::MessageScope);
        };
        match locked.get(thread_id.as_str()) {
            Some(parent_resource) if parent_resource.as_deref() == resource.as_deref() => {}
            _ => return Err(MemoryError::MessageScope),
        }
        let locked_tuple = sqlx::query(LOCK_MESSAGE_TUPLE)
            .bind(id)
            .bind(thread_id)
            .bind(resource.as_deref())
            .fetch_optional(&mut **tx)
            .await?;
        if locked_tuple.is_none() {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

fn verify_sources_match_destinations(
    messages: &[NewMessage<'_>],
    discovered: &HashMap<String, Discovered>,
) -> Result<(), MemoryError> {
    for message in messages {
        if let Some((_id, thread_id, resource)) = discovered.get(message.id) {
            if thread_id != message.thread_id
                || resource.as_deref() != Some(message.resource_id)
            {
                return Err(MemoryError::MessageScope);
            }
        }
    }
    Ok(())
}

async fn bump_threads(
    tx: &mut Transaction<'_, Postgres>,
    destinations: &[(&str, &str)],
) -> Result<(), MemoryError> {
    for (thread_id, _) in destinations {
        let bumped = sqlx::query(BUMP_THREAD)
            .bind(thread_id)
            .execute(&mut **tx)
            .await?;
        if bumped.rows_affected() == 0 {
            return Err(MemoryError::ThreadNotFound((*thread_id).to_owned()));
        }
    }
    Ok(())
}

async fn write_verified_plan(
    tx: &mut Transaction<'_, Postgres>,
    messages: &[NewMessage<'_>],
    discovered: &HashMap<String, Discovered>,
) -> Result<(), MemoryError> {
    let mut inserted: HashMap<&str, (&str, &str)> = HashMap::with_capacity(messages.len());
    for message in messages {
        if discovered.contains_key(message.id) {
            update_message(tx, message).await?;
            continue;
        }
        match inserted.get(message.id) {
            Some(previous) if *previous == (message.thread_id, message.resource_id) => {
                update_message(tx, message).await?;
            }
            Some(_) => return Err(MemoryError::MessageScope),
            None => {
                if insert_message_only(tx, message).await? {
                    inserted.insert(message.id, (message.thread_id, message.resource_id));
                } else {
                    return Err(MemoryError::MessageScope);
                }
            }
        }
    }
    Ok(())
}

async fn update_message(
    tx: &mut Transaction<'_, Postgres>,
    message: &NewMessage<'_>,
) -> Result<(), MemoryError> {
    let updated = sqlx::query(UPDATE_MESSAGE)
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.resource_id)
        .execute(&mut **tx)
        .await?;
    if updated.rows_affected() == 1 {
        Ok(())
    } else {
        Err(MemoryError::MessageScope)
    }
}

async fn insert_message_only(
    tx: &mut Transaction<'_, Postgres>,
    message: &NewMessage<'_>,
) -> Result<bool, MemoryError> {
    let inserted = sqlx::query(INSERT_MESSAGE)
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.created_at)
        .bind(message.resource_id)
        .execute(&mut **tx)
        .await?;
    Ok(inserted.rows_affected() == 1)
}