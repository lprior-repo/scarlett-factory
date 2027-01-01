use scarlett_runtime::api_runs::{
    ApiRunError, FollowConfig, FollowEnd, Following, ItemBody, StreamItem,
};
use scarlett_runtime::flow::store::{codec, types::Record};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

pub const WAIT: Duration = Duration::from_secs(20);

pub fn config(poll: Duration) -> FollowConfig {
    FollowConfig {
        buffer: 64,
        batch: 16,
        poll,
        stall: Duration::from_secs(5),
    }
}

pub async fn append(
    pool: &PgPool,
    run: Uuid,
    first: i64,
    tag: &str,
    from: usize,
    count: usize,
) -> Result<(), String> {
    let records: Vec<Record> = (0..count)
        .map(|offset| Record {
            origin: "host".to_owned(),
            body: json!({"tag": tag, "i": from + offset}).to_string(),
        })
        .collect();
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body)
         VALUES ($1, 0, $2, $3, $4)",
    )
    .bind(run)
    .bind(first)
    .bind(i32::try_from(count).map_err(|e| e.to_string())?)
    .bind(codec::encode(&records).map_err(|e| e.to_string())?)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn finish(pool: &PgPool, run: Uuid, status: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.run SET status = $2, finished_at = now() WHERE run_id = $1")
        .bind(run)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn drain(following: &mut Following) -> Result<Vec<StreamItem>, Box<dyn std::error::Error>> {
    let mut out = Vec::new();
    loop {
        match tokio::time::timeout(WAIT, following.next()).await? {
            Ok(Some(item)) => out.push(item),
            Ok(None) => return Ok(out),
            Err(end) => return Err(Box::new(end)),
        }
    }
}

pub fn tagged(items: &[StreamItem], tag: &str) -> Vec<u64> {
    items
        .iter()
        .filter_map(|item| match &item.body {
            ItemBody::Record { body, .. } if body["tag"] == tag => body["i"].as_u64(),
            _ => None,
        })
        .collect()
}

pub fn dense(items: &[StreamItem], first: u64) -> bool {
    items
        .iter()
        .enumerate()
        .all(|(offset, item)| u64::try_from(offset).is_ok_and(|n| item.seq == first + n))
}

pub fn body_of(item: &StreamItem) -> Option<&Value> {
    match &item.body {
        ItemBody::Record { body, .. } => Some(body),
        ItemBody::Lifecycle { .. } => None,
    }
}

pub fn not_found<T>(result: Result<T, ApiRunError>) -> bool {
    matches!(result, Err(ApiRunError::NotFound))
}

pub fn is_slow(end: &FollowEnd) -> bool {
    matches!(end, FollowEnd::SlowReader)
}
