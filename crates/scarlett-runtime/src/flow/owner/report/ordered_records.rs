use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use super::invalid;
use scarlett_flow::limits::MAX_LOG_RECORDS;

pub(super) struct External {
    at: DateTime<Utc>,
    firing: Option<u64>,
    value: Value,
}

pub(super) async fn load(
    tx: &mut Transaction<'_, Postgres>, project: &str, run: Uuid, execution: i32,
) -> Result<Vec<External>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT c.recorded_at AS at, c.firing, c.checkpoint_sha, c.branch, c.attempt
         FROM public.scarlett_api_run_stage_checkpoints c
         JOIN flow.run r ON r.run_id = c.run_id AND r.project_id = c.project_id
         WHERE r.project_id = $1 AND r.run_id = $2 AND c.execution = $3
         ORDER BY c.recorded_at, c.firing, c.attempt LIMIT $4",
    ).bind(project).bind(run).bind(execution).bind((MAX_LOG_RECORDS + 1) as i64)
        .fetch_all(&mut **tx).await?;
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let firing: i64 = row.try_get("firing")?;
        records.push(External {
            at: row.try_get("at")?,
            firing: Some(u64::try_from(firing).map_err(|_| invalid())?),
            value: json!({"kind":"checkpoint", "firing":firing,
                "attempt":row.try_get::<i32,_>("attempt")?,
                "checkpoint_sha":row.try_get::<String,_>("checkpoint_sha")?,
                "branch":row.try_get::<String,_>("branch")?}),
        });
    }
    let rows = sqlx::query(
        "SELECT p.at, p.seq, p.kind, p.body FROM public.scarlett_api_run_records p
         JOIN flow.run r ON r.run_id = p.run_id AND r.project_id = p.project_id
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.execution = $3
         ORDER BY p.at, p.seq LIMIT $4",
    ).bind(project).bind(run).bind(execution).bind((MAX_LOG_RECORDS + 1) as i64)
        .fetch_all(&mut **tx).await?;
    for row in rows {
        records.push(External { at: row.try_get("at")?, firing: None,
            value: json!({"kind":row.try_get::<String,_>("kind")?,
                "seq":row.try_get::<i64,_>("seq")?, "body":row.try_get::<Value,_>("body")?}) });
    }
    if records.len() > MAX_LOG_RECORDS { return Err(invalid()); }
    Ok(records)
}

pub(super) fn project(
    frames: &[Value], times: &[DateTime<Utc>], external: Vec<External>, active: bool,
) -> Result<Vec<Value>, sqlx::Error> {
    if frames.len() != times.len() { return Err(invalid()); }
    let mut events = Vec::new();
    let mut finished = BTreeMap::new();
    for (frame, at) in frames.iter().zip(times) {
        let entries = frame.get("events").and_then(Value::as_array).ok_or_else(invalid)?;
        for entry in entries {
            if entry.get("kind").and_then(Value::as_str) == Some("finished") {
                if let Some(firing) = entry.get("firing").and_then(Value::as_u64) {
                    finished.insert(firing, events.len());
                }
            }
            events.push((*at, json!({"source":"execution", "at":at, "event":entry})));
        }
    }
    if events.len().checked_add(external.len()).filter(|n| *n <= MAX_LOG_RECORDS).is_none() {
        return Err(invalid());
    }
    let mut ordered = Vec::with_capacity(events.len() + external.len());
    let mut positions = BTreeMap::<usize, Vec<External>>::new();
    let mut clock = Vec::new();
    for record in external {
        match record.firing.and_then(|id| finished.get(&id).copied()) {
            Some(index) => positions.entry(index).or_default().push(record),
            None => clock.push(record),
        }
    }
    clock.sort_by_key(|record| record.at);
    let barrier = if active {
        clock.iter().find(|record| record.firing.is_some()).map(|record| record.at)
    } else {
        None
    };
    let mut clock = clock.into_iter().peekable();
    for (index, (at, event)) in events.into_iter().enumerate() {
        while clock.peek().is_some_and(|record| record.at <= at) {
            if clock.peek().is_some_and(|record| record.firing.is_some() && active) {
                return Ok(ordered);
            }
            if let Some(record) = clock.next() { ordered.push(external_value(record)); }
        }
        if barrier.is_some_and(|cutoff| at >= cutoff) { return Ok(ordered); }
        ordered.push(event);
        if let Some(records) = positions.remove(&index) {
            ordered.extend(records.into_iter().map(external_value));
        }
    }
    for record in clock {
        if active && record.firing.is_some() { break; }
        ordered.push(external_value(record));
    }
    Ok(ordered)
}

fn external_value(record: External) -> Value {
    json!({"source":"platform", "at":record.at, "record":record.value})
}
