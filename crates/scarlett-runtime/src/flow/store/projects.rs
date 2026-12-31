use sqlx::types::Uuid;
use sqlx::{PgPool, Row};

use super::codec;
use super::inbox::enqueue_locked;
use super::types::Record;

pub async fn status(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT status FROM flow.run
         WHERE project_id = $1 AND run_id = $2",
    )
    .bind(project)
    .bind(run)
    .fetch_optional(pool)
    .await
}

pub async fn records(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: i32,
    after: i64,
    limit: i64,
) -> Result<Vec<Record>, sqlx::Error> {
    if execution < 0 || after < -1 || limit <= 0 {
        return Err(sqlx::Error::Protocol("invalid record page".into()));
    }
    let limit = limit.min(100);
    let rows = sqlx::query(
        "SELECT r.first_seq, r.count, r.body
         FROM flow.record r
         JOIN flow.run f ON f.run_id = r.run_id
         WHERE f.project_id = $1 AND r.run_id = $2
           AND r.execution = $3
           AND r.first_seq + r.count > $4
         ORDER BY r.first_seq ASC
         LIMIT 101",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .bind(after)
    .fetch_all(pool)
    .await?;
    let mut frames = Vec::with_capacity(rows.len());
    let mut next_seq = after.checked_add(1);
    for row in rows {
        let first_seq: i64 = row.try_get("first_seq")?;
        let count: i32 = row.try_get("count")?;
        if first_seq < 0 || count <= 0 {
            return Err(sqlx::Error::Protocol("invalid record range".into()));
        }
        let end_seq = first_seq
            .checked_add(i64::from(count))
            .ok_or_else(|| sqlx::Error::Protocol("record range overflow".into()))?;
        let expected =
            next_seq.ok_or_else(|| sqlx::Error::Protocol("record cursor overflow".into()))?;
        if first_seq > expected || (first_seq < expected && end_seq < expected) {
            return Err(sqlx::Error::Protocol("record gap or overlap".into()));
        }
        next_seq = Some(end_seq);
        let body: Vec<u8> = row.try_get("body")?;
        if !frames.is_empty() && first_seq != expected {
            return Err(sqlx::Error::Protocol("record gap or overlap".into()));
        }
        frames.push((first_seq, count, body));
    }
    let mut result = Vec::new();
    for (first_seq, count, body) in frames {
        let decoded = codec::decode(&body)?;
        if decoded.len() != count as usize {
            return Err(sqlx::Error::Protocol("record count mismatch".into()));
        }
        for (offset, record) in decoded.into_iter().enumerate() {
            if first_seq + offset as i64 <= after {
                continue;
            }
            result.push(record);
            if result.len() >= limit as usize {
                break;
            }
        }
        if result.len() >= limit as usize {
            break;
        }
    }
    Ok(result)
}

pub async fn send(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    key: &str,
    body: &str,
) -> Result<bool, sqlx::Error> {
    super::inbox::validate_external_key(key)?;
    send_scoped(pool, project, run, key, body).await
}

pub async fn send_external(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    key: &str,
    body: &str,
) -> Result<bool, sqlx::Error> {
    if key.is_empty()
        || key.len() > super::inbox::MAX_DEDUPE_KEY - "external:".len()
        || key.contains('\0')
    {
        return Err(sqlx::Error::Protocol("invalid external dedupe key".into()));
    }
    send_scoped(pool, project, run, &format!("external:{key}"), body).await
}

async fn send_scoped(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    key: &str,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let scoped = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM flow.run
         WHERE project_id = $1 AND run_id = $2 AND status = 'running'
         FOR SHARE",
    )
    .bind(project)
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    if !scoped {
        tx.commit().await?;
        return Ok(false);
    }
    let inserted = enqueue_locked(&mut tx, run, key, body).await?;
    tx.commit().await?;
    Ok(inserted)
}
