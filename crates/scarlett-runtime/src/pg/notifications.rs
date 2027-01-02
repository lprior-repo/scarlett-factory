use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub id: String,
    pub coalesced_count: i32,
}

fn signal_field<'a>(signal: &'a Value, field: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    match signal.get(field) {
        Some(value) => value,
        None => &NULL,
    }
}

fn validate_signal(signal: &Value) -> sqlx::Result<()> {
    for field in ["source", "kind", "summary"] {
        if !signal_field(signal, field).is_string() {
            return Err(sqlx::Error::Protocol(format!(
                "notification is missing string {field}"
            )));
        }
    }
    Ok(())
}

fn has_coalesce_key(signal: &Value) -> bool {
    ["dedupeKey", "coalesceKey"].iter().any(|key| {
        signal_field(signal, key)
            .as_str()
            .is_some_and(|s| !s.is_empty())
    })
}

async fn coalesce_existing(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    agent: &str,
    signal: &Value,
) -> sqlx::Result<Option<Receipt>> {
    let scope = json!([
        thread,
        resource,
        agent,
        signal_field(signal, "source"),
        signal_field(signal, "kind")
    ]);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(scope.to_string())
        .execute(&mut **tx)
        .await?;
    let existing = sqlx::query_as::<_, (String, i32)>(
            r#"UPDATE scarlett_notifications SET
                 summary = $4->>'summary', priority = COALESCE($4->>'priority','medium'),
                 payload = COALESCE(NULLIF($4->'payload','null'), payload),
                 attributes = COALESCE(COALESCE(attributes,'{}') || NULLIF($4->'attributes','null'), attributes),
                 metadata = COALESCE(COALESCE(metadata,'{}') || NULLIF($4->'metadata','null'), metadata),
                 "updatedAt" = now(), "updatedAtZ" = now(), "coalescedCount" = "coalescedCount" + 1,
                 "deliverAt" = COALESCE(($4->>'deliverAt')::timestamptz, "deliverAt"),
                 "deliverAtZ" = COALESCE(($4->>'deliverAt')::timestamptz, "deliverAtZ"),
                 "summaryAt" = COALESCE(($4->>'summaryAt')::timestamptz, "summaryAt"),
                 "summaryAtZ" = COALESCE(($4->>'summaryAt')::timestamptz, "summaryAtZ"),
                 "deliveryReason" = COALESCE($4->>'deliveryReason',"deliveryReason")
               WHERE "threadId"=$1 AND id = (
                 SELECT id FROM scarlett_notifications
                 WHERE "threadId"=$1 AND "resourceId"=$2 AND "agentId"=$3 AND status='pending'
                   AND source=$4->>'source' AND kind=$4->>'kind'
                   AND ("dedupeKey"=NULLIF($4->>'dedupeKey','') OR "coalesceKey"=NULLIF($4->>'coalesceKey',''))
                 ORDER BY "updatedAt" DESC, id LIMIT 1 FOR UPDATE
               ) RETURNING id, "coalescedCount""#,
        )
        .bind(thread).bind(resource).bind(agent).bind(signal)
        .fetch_optional(&mut **tx).await?;
    Ok(existing.map(|(id, coalesced_count)| Receipt {
        id,
        coalesced_count,
    }))
}

async fn insert_notification(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    agent: &str,
    signal: &Value,
) -> sqlx::Result<Receipt> {
    let id = sqlx::query_scalar(
        r#"INSERT INTO scarlett_notifications (
             id, "threadId", "resourceId", "agentId", source, kind, priority, status, summary, payload,
             "sourceId", "dedupeKey", "coalesceKey", "coalescedCount", attributes, metadata,
             "createdAt", "createdAtZ", "updatedAt", "updatedAtZ", "deliveryReason", "deliveryAttempts",
             "deliverAt", "deliverAtZ", "summaryAt", "summaryAtZ"
           ) VALUES (
             gen_random_uuid()::text, $1, $2, $3, $4->>'source', $4->>'kind',
             COALESCE($4->>'priority','medium'), 'pending', $4->>'summary', NULLIF($4->'payload','null'),
             $4->>'sourceId', $4->>'dedupeKey', $4->>'coalesceKey', 1,
             NULLIF($4->'attributes','null'), NULLIF($4->'metadata','null'),
             COALESCE(($4->>'createdAt')::timestamptz, now()), COALESCE(($4->>'createdAt')::timestamptz, now()),
             now(), now(), $4->>'deliveryReason', 0, ($4->>'deliverAt')::timestamptz,
             COALESCE(($4->>'deliverAt')::timestamptz,now()), ($4->>'summaryAt')::timestamptz,
             COALESCE(($4->>'summaryAt')::timestamptz,now())
           ) RETURNING id"#,
    ).bind(thread).bind(resource).bind(agent).bind(signal).fetch_one(&mut **tx).await?;
    Ok(Receipt {
        id,
        coalesced_count: 1,
    })
}

pub async fn receive(
    tx: &mut Transaction<'_, Postgres>,
    thread: &str,
    resource: &str,
    agent: &str,
    signal: &Value,
) -> sqlx::Result<Receipt> {
    validate_signal(signal)?;
    if has_coalesce_key(signal) {
        if let Some(receipt) = coalesce_existing(tx, thread, resource, agent, signal).await? {
            return Ok(receipt);
        }
    }
    insert_notification(tx, thread, resource, agent, signal).await
}
