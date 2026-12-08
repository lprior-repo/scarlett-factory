//! PostgreSQL persistence for `mastra_notifications`: coalescing inserts, due listing, status
//! transitions and delivery-attempt records. Ported from `@mastra/pg` `NotificationsPG`
//! (`createNotification`, `findCoalescable`, `listDueNotifications`, `updateNotification`,
//! `updateNotificationsStatus`) against the schema captured from the shipped store.
//!
//! Timestamps cross this boundary as epoch milliseconds and are stored as naive UTC
//! `timestamp` columns, exactly as the shipped table does. Coalescing runs under a transaction
//! scoped advisory lock so two concurrent inserts for the same key cannot both create a row;
//! the shipped store has no such lock.

use std::fmt;

use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgRow};

/// Lifecycle state of a notification. Only `Pending` rows are candidates for coalescing and due
/// delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationStatus {
    Pending,
    Delivered,
    Seen,
    Dismissed,
    Archived,
    Discarded,
    Failed,
}

impl NotificationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Delivered => "delivered",
            Self::Seen => "seen",
            Self::Dismissed => "dismissed",
            Self::Archived => "archived",
            Self::Discarded => "discarded",
            Self::Failed => "failed",
        }
    }

    fn parse(raw: &str) -> Result<Self, NotificationStoreError> {
        match raw {
            "pending" => Ok(Self::Pending),
            "delivered" => Ok(Self::Delivered),
            "seen" => Ok(Self::Seen),
            "dismissed" => Ok(Self::Dismissed),
            "archived" => Ok(Self::Archived),
            "discarded" => Ok(Self::Discarded),
            "failed" => Ok(Self::Failed),
            other => Err(NotificationStoreError::UnknownStatus(other.to_owned())),
        }
    }
}

/// Failure while reading or writing notification rows.
#[derive(Debug)]
pub enum NotificationStoreError {
    Database(sqlx::Error),
    UnknownStatus(String),
    NotFound { thread_id: String, id: String },
}

impl fmt::Display for NotificationStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => write!(f, "notification storage failed: {error}"),
            Self::UnknownStatus(status) => write!(f, "unknown notification status `{status}`"),
            Self::NotFound { thread_id, id } => {
                write!(f, "notification {id} was not found for thread {thread_id}")
            }
        }
    }
}

impl std::error::Error for NotificationStoreError {}

impl From<sqlx::Error> for NotificationStoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// A notification to create, or to fold into a matching pending notification.
#[derive(Clone, Debug, PartialEq)]
pub struct NewNotification<'a> {
    pub id: &'a str,
    pub thread_id: &'a str,
    pub source: &'a str,
    pub kind: &'a str,
    /// `None` keeps the existing priority on coalesce, and defaults to `medium` on insert.
    pub priority: Option<&'a str>,
    pub summary: &'a str,
    pub payload: Option<&'a Value>,
    pub resource_id: Option<&'a str>,
    pub agent_id: Option<&'a str>,
    pub source_id: Option<&'a str>,
    pub dedupe_key: Option<&'a str>,
    pub coalesce_key: Option<&'a str>,
    pub attributes: Option<&'a Value>,
    pub metadata: Option<&'a Value>,
    pub deliver_at_ms: Option<i64>,
    pub summary_at_ms: Option<i64>,
    pub delivery_reason: Option<&'a str>,
    pub now_ms: i64,
}

/// A stored notification row, timestamps as epoch milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct NotificationRow {
    pub id: String,
    pub thread_id: String,
    pub source: String,
    pub kind: String,
    pub priority: String,
    pub status: NotificationStatus,
    pub summary: String,
    pub payload: Option<Value>,
    pub resource_id: Option<String>,
    pub agent_id: Option<String>,
    pub source_id: Option<String>,
    pub dedupe_key: Option<String>,
    pub coalesce_key: Option<String>,
    pub coalesced_count: i32,
    pub attributes: Option<Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub delivered_at_ms: Option<i64>,
    pub seen_at_ms: Option<i64>,
    pub dismissed_at_ms: Option<i64>,
    pub archived_at_ms: Option<i64>,
    pub discarded_at_ms: Option<i64>,
    pub deliver_at_ms: Option<i64>,
    pub summary_at_ms: Option<i64>,
    pub delivery_reason: Option<String>,
    pub delivery_attempts: i32,
    pub last_delivery_attempt_at_ms: Option<i64>,
    pub last_delivery_error: Option<String>,
    pub delivered_signal_id: Option<String>,
    pub summary_signal_id: Option<String>,
    pub metadata: Option<Value>,
}

/// Query for notifications that are pending and whose `deliver_at` or `summary_at` has passed.
#[derive(Clone, Copy, Debug)]
pub struct DueQuery<'a> {
    pub now_ms: i64,
    pub agent_id: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub limit: Option<i64>,
}

const SELECT_ROW: &str = r#"
SELECT id, "threadId", source, kind, priority, status, summary, payload,
       "resourceId", "agentId", "sourceId", "dedupeKey", "coalesceKey", "coalescedCount",
       attributes,
       round(extract(epoch from "createdAt") * 1000)::bigint AS created_at_ms,
       round(extract(epoch from "updatedAt") * 1000)::bigint AS updated_at_ms,
       round(extract(epoch from "deliveredAt") * 1000)::bigint AS delivered_at_ms,
       round(extract(epoch from "seenAt") * 1000)::bigint AS seen_at_ms,
       round(extract(epoch from "dismissedAt") * 1000)::bigint AS dismissed_at_ms,
       round(extract(epoch from "archivedAt") * 1000)::bigint AS archived_at_ms,
       round(extract(epoch from "discardedAt") * 1000)::bigint AS discarded_at_ms,
       round(extract(epoch from "deliverAt") * 1000)::bigint AS deliver_at_ms,
       round(extract(epoch from "summaryAt") * 1000)::bigint AS summary_at_ms,
       "deliveryReason", "deliveryAttempts",
       round(extract(epoch from "lastDeliveryAttemptAt") * 1000)::bigint AS last_delivery_attempt_at_ms,
       "lastDeliveryError", "deliveredSignalId", "summarySignalId", metadata
FROM mastra_notifications
"#;

fn row_to_notification(row: &PgRow) -> Result<NotificationRow, NotificationStoreError> {
    let status: String = row.try_get("status")?;
    Ok(NotificationRow {
        id: row.try_get("id")?,
        thread_id: row.try_get("threadId")?,
        source: row.try_get("source")?,
        kind: row.try_get("kind")?,
        priority: row.try_get("priority")?,
        status: NotificationStatus::parse(&status)?,
        summary: row.try_get("summary")?,
        payload: row.try_get("payload")?,
        resource_id: row.try_get("resourceId")?,
        agent_id: row.try_get("agentId")?,
        source_id: row.try_get("sourceId")?,
        dedupe_key: row.try_get("dedupeKey")?,
        coalesce_key: row.try_get("coalesceKey")?,
        coalesced_count: row.try_get("coalescedCount")?,
        attributes: row.try_get("attributes")?,
        created_at_ms: row.try_get("created_at_ms")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
        delivered_at_ms: row.try_get("delivered_at_ms")?,
        seen_at_ms: row.try_get("seen_at_ms")?,
        dismissed_at_ms: row.try_get("dismissed_at_ms")?,
        archived_at_ms: row.try_get("archived_at_ms")?,
        discarded_at_ms: row.try_get("discarded_at_ms")?,
        deliver_at_ms: row.try_get("deliver_at_ms")?,
        summary_at_ms: row.try_get("summary_at_ms")?,
        delivery_reason: row.try_get("deliveryReason")?,
        delivery_attempts: row.try_get("deliveryAttempts")?,
        last_delivery_attempt_at_ms: row.try_get("last_delivery_attempt_at_ms")?,
        last_delivery_error: row.try_get("lastDeliveryError")?,
        delivered_signal_id: row.try_get("deliveredSignalId")?,
        summary_signal_id: row.try_get("summarySignalId")?,
        metadata: row.try_get("metadata")?,
    })
}

/// Inserts a notification, or folds it into the newest pending row with the same thread, source,
/// kind, agent, resource and dedupe/coalesce key. Coalescing replaces the summary, keeps existing
/// payload/priority/timing when the input omits them, shallow-merges attributes and metadata, and
/// increments `coalesced_count`. Runs under a transaction-scoped advisory lock.
pub async fn create_or_coalesce(
    pool: &PgPool,
    input: &NewNotification<'_>,
) -> Result<NotificationRow, NotificationStoreError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{}|{}|{}", input.thread_id, input.source, input.kind))
        .execute(&mut *tx)
        .await?;

    let coalescable = if input.dedupe_key.is_some() || input.coalesce_key.is_some() {
        sqlx::query_scalar::<_, String>(
            r#"SELECT id FROM mastra_notifications
               WHERE "threadId" = $1 AND source = $2 AND kind = $3 AND status = 'pending'
                 AND (("agentId" = $4::text) OR ("agentId" IS NULL AND $4::text IS NULL))
                 AND (("resourceId" = $5::text) OR ("resourceId" IS NULL AND $5::text IS NULL))
                 AND (($6::text IS NOT NULL AND "dedupeKey" = $6::text)
                   OR ($7::text IS NOT NULL AND "coalesceKey" = $7::text))
               ORDER BY "updatedAt" DESC LIMIT 1"#,
        )
        .bind(input.thread_id)
        .bind(input.source)
        .bind(input.kind)
        .bind(input.agent_id)
        .bind(input.resource_id)
        .bind(input.dedupe_key)
        .bind(input.coalesce_key)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    };

    let row = match coalescable {
        Some(existing_id) => {
            sqlx::query(
                r#"UPDATE mastra_notifications SET
                     summary = $3,
                     payload = COALESCE($4::jsonb, payload),
                     priority = COALESCE($5, priority),
                     attributes = CASE WHEN $6::jsonb IS NULL THEN attributes
                                       ELSE COALESCE(attributes, '{}'::jsonb) || $6::jsonb END,
                     metadata = CASE WHEN $7::jsonb IS NULL THEN metadata
                                     ELSE COALESCE(metadata, '{}'::jsonb) || $7::jsonb END,
                     "deliverAt" = COALESCE(to_timestamp($8::float8 / 1000.0) AT TIME ZONE 'UTC', "deliverAt"),
                     "summaryAt" = COALESCE(to_timestamp($9::float8 / 1000.0) AT TIME ZONE 'UTC', "summaryAt"),
                     "deliveryReason" = COALESCE($10, "deliveryReason"),
                     "coalescedCount" = "coalescedCount" + 1,
                     "updatedAt" = to_timestamp($11::float8 / 1000.0) AT TIME ZONE 'UTC',
                     "updatedAtZ" = to_timestamp($11::float8 / 1000.0)
                   WHERE "threadId" = $1 AND id = $2"#,
            )
            .bind(input.thread_id)
            .bind(&existing_id)
            .bind(input.summary)
            .bind(input.payload)
            .bind(input.priority)
            .bind(input.attributes)
            .bind(input.metadata)
            .bind(input.deliver_at_ms.map(|ms| ms as f64))
            .bind(input.summary_at_ms.map(|ms| ms as f64))
            .bind(input.delivery_reason)
            .bind(input.now_ms as f64)
            .execute(&mut *tx)
            .await?;
            fetch_in(&mut tx, input.thread_id, &existing_id).await?
        }
        None => {
            sqlx::query(
                r#"INSERT INTO mastra_notifications (
                     id, "threadId", source, kind, priority, status, summary, payload,
                     "resourceId", "agentId", "sourceId", "dedupeKey", "coalesceKey",
                     "coalescedCount", attributes,
                     "createdAt", "createdAtZ", "updatedAt", "updatedAtZ",
                     "deliverAt", "summaryAt", "deliveryReason", "deliveryAttempts", metadata)
                   VALUES ($1, $2, $3, $4, COALESCE($5, 'medium'), 'pending', $6, $7,
                           $8, $9, $10, $11, $12, 1, $13,
                           to_timestamp($14::float8 / 1000.0) AT TIME ZONE 'UTC',
                           to_timestamp($14::float8 / 1000.0),
                           to_timestamp($14::float8 / 1000.0) AT TIME ZONE 'UTC',
                           to_timestamp($14::float8 / 1000.0),
                           to_timestamp($15::float8 / 1000.0) AT TIME ZONE 'UTC',
                           to_timestamp($16::float8 / 1000.0) AT TIME ZONE 'UTC',
                           $17, 0, $18)"#,
            )
            .bind(input.id)
            .bind(input.thread_id)
            .bind(input.source)
            .bind(input.kind)
            .bind(input.priority)
            .bind(input.summary)
            .bind(input.payload)
            .bind(input.resource_id)
            .bind(input.agent_id)
            .bind(input.source_id)
            .bind(input.dedupe_key)
            .bind(input.coalesce_key)
            .bind(input.attributes)
            .bind(input.now_ms as f64)
            .bind(input.deliver_at_ms.map(|ms| ms as f64))
            .bind(input.summary_at_ms.map(|ms| ms as f64))
            .bind(input.delivery_reason)
            .bind(input.metadata)
            .execute(&mut *tx)
            .await?;
            fetch_in(&mut tx, input.thread_id, input.id).await?
        }
    };
    tx.commit().await?;
    Ok(row)
}

async fn fetch_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    thread_id: &str,
    id: &str,
) -> Result<NotificationRow, NotificationStoreError> {
    let row = sqlx::query(&format!(r#"{SELECT_ROW} WHERE "threadId" = $1 AND id = $2"#))
        .bind(thread_id)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| NotificationStoreError::NotFound {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        })?;
    row_to_notification(&row)
}

/// Reads one notification by thread and id.
pub async fn get(
    pool: &PgPool,
    thread_id: &str,
    id: &str,
) -> Result<Option<NotificationRow>, NotificationStoreError> {
    sqlx::query(&format!(r#"{SELECT_ROW} WHERE "threadId" = $1 AND id = $2"#))
        .bind(thread_id)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(row_to_notification)
        .transpose()
}

/// Pending notifications whose delivery or summary time has passed, oldest due first.
pub async fn list_due(
    pool: &PgPool,
    query: DueQuery<'_>,
) -> Result<Vec<NotificationRow>, NotificationStoreError> {
    let now = query.now_ms as f64;
    let rows = sqlx::query(&format!(
        r#"{SELECT_ROW}
           WHERE status = 'pending'
             AND (("deliverAt" IS NOT NULL AND "deliverAt" <= to_timestamp($1::float8 / 1000.0) AT TIME ZONE 'UTC')
               OR ("summaryAt" IS NOT NULL AND "summaryAt" <= to_timestamp($1::float8 / 1000.0) AT TIME ZONE 'UTC'))
             AND ($2::text IS NULL OR "agentId" = $2::text)
             AND ($3::text IS NULL OR "resourceId" = $3::text)
           ORDER BY LEAST("deliverAt", "summaryAt") ASC NULLS LAST, "updatedAt" ASC
           LIMIT COALESCE($4::bigint, 9223372036854775807)"#
    ))
    .bind(now)
    .bind(query.agent_id)
    .bind(query.resource_id)
    .bind(query.limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_notification).collect()
}

/// Sets the status of the given ids in one thread and stamps the matching lifecycle timestamp.
/// Returns the updated rows.
pub async fn update_status(
    pool: &PgPool,
    thread_id: &str,
    ids: &[String],
    status: NotificationStatus,
    now_ms: i64,
) -> Result<Vec<NotificationRow>, NotificationStoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let stamp = status_timestamp_column(status);
    let set_stamp = stamp.map_or(String::new(), |column| {
        format!(r#", "{column}" = to_timestamp($3::float8 / 1000.0) AT TIME ZONE 'UTC'"#)
    });
    let rows = sqlx::query(&format!(
        r#"UPDATE mastra_notifications
           SET status = $4, "updatedAt" = to_timestamp($3::float8 / 1000.0) AT TIME ZONE 'UTC',
               "updatedAtZ" = to_timestamp($3::float8 / 1000.0){set_stamp}
           WHERE "threadId" = $1 AND id = ANY($2::text[])
           RETURNING id"#
    ))
    .bind(thread_id)
    .bind(ids)
    .bind(now_ms as f64)
    .bind(status.as_str())
    .fetch_all(pool)
    .await?;
    let mut updated = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: String = row.try_get("id")?;
        updated.push(
            get(pool, thread_id, &id)
                .await?
                .ok_or_else(|| NotificationStoreError::NotFound {
                    thread_id: thread_id.to_owned(),
                    id,
                })?,
        );
    }
    Ok(updated)
}

/// Records one failed delivery attempt, ported from the shipped `recordDeliveryFailure`. The
/// attempt count moves to the next value, saturating at `max_attempts`; the row becomes `failed`
/// once the count reaches the limit. The attempt time and error are always stored. Computed in
/// one statement so concurrent failures cannot lose an increment.
pub async fn record_delivery_failure(
    pool: &PgPool,
    thread_id: &str,
    id: &str,
    now_ms: i64,
    error: &str,
    max_attempts: i32,
) -> Result<NotificationRow, NotificationStoreError> {
    let result = sqlx::query(
        r#"UPDATE mastra_notifications
           SET "deliveryAttempts" = CASE WHEN "deliveryAttempts" >= $5 THEN "deliveryAttempts"
                                         ELSE "deliveryAttempts" + 1 END,
               status = CASE WHEN "deliveryAttempts" + 1 >= $5 THEN 'failed' ELSE status END,
               "lastDeliveryAttemptAt" = to_timestamp($3::float8 / 1000.0) AT TIME ZONE 'UTC',
               "lastDeliveryAttemptAtZ" = to_timestamp($3::float8 / 1000.0),
               "lastDeliveryError" = $4,
               "updatedAt" = to_timestamp($3::float8 / 1000.0) AT TIME ZONE 'UTC',
               "updatedAtZ" = to_timestamp($3::float8 / 1000.0)
           WHERE "threadId" = $1 AND id = $2"#,
    )
    .bind(thread_id)
    .bind(id)
    .bind(now_ms as f64)
    .bind(error)
    .bind(max_attempts)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(NotificationStoreError::NotFound {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        });
    }
    get(pool, thread_id, id)
        .await?
        .ok_or_else(|| NotificationStoreError::NotFound {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        })
}

/// Records that a row's summary was accepted: clears `summaryAt`, stores the summary signal id
/// and the attempt time. Ported from the shipped `sendNotificationSummary` row update.
pub async fn mark_summary_sent(
    pool: &PgPool,
    thread_id: &str,
    id: &str,
    summary_signal_id: &str,
    now_ms: i64,
) -> Result<NotificationRow, NotificationStoreError> {
    let result = sqlx::query(
        r#"UPDATE mastra_notifications
           SET "summaryAt" = NULL,
               "summarySignalId" = $3,
               "lastDeliveryAttemptAt" = to_timestamp($4::float8 / 1000.0) AT TIME ZONE 'UTC',
               "lastDeliveryAttemptAtZ" = to_timestamp($4::float8 / 1000.0),
               "updatedAt" = to_timestamp($4::float8 / 1000.0) AT TIME ZONE 'UTC',
               "updatedAtZ" = to_timestamp($4::float8 / 1000.0)
           WHERE "threadId" = $1 AND id = $2"#,
    )
    .bind(thread_id)
    .bind(id)
    .bind(summary_signal_id)
    .bind(now_ms as f64)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(NotificationStoreError::NotFound {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        });
    }
    get(pool, thread_id, id)
        .await?
        .ok_or_else(|| NotificationStoreError::NotFound {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        })
}

/// Marks a notification delivered, recording the signal that delivered it. Only the first
/// delivered signal is kept: a later call leaves an already delivered row unchanged.
pub async fn mark_delivered(
    pool: &PgPool,
    thread_id: &str,
    id: &str,
    delivered_signal_id: &str,
    now_ms: i64,
) -> Result<NotificationRow, NotificationStoreError> {
    sqlx::query(
        r#"UPDATE mastra_notifications
           SET status = 'delivered',
               "deliveredAt" = to_timestamp($4::float8 / 1000.0) AT TIME ZONE 'UTC',
               "deliveredAtZ" = to_timestamp($4::float8 / 1000.0),
               "deliveredSignalId" = $3,
               "updatedAt" = to_timestamp($4::float8 / 1000.0) AT TIME ZONE 'UTC',
               "updatedAtZ" = to_timestamp($4::float8 / 1000.0)
           WHERE "threadId" = $1 AND id = $2 AND "deliveredSignalId" IS NULL"#,
    )
    .bind(thread_id)
    .bind(id)
    .bind(delivered_signal_id)
    .bind(now_ms as f64)
    .execute(pool)
    .await?;
    get(pool, thread_id, id)
        .await?
        .ok_or_else(|| NotificationStoreError::NotFound {
            thread_id: thread_id.to_owned(),
            id: id.to_owned(),
        })
}

const fn status_timestamp_column(status: NotificationStatus) -> Option<&'static str> {
    match status {
        NotificationStatus::Pending => None,
        NotificationStatus::Delivered => Some("deliveredAt"),
        NotificationStatus::Seen => Some("seenAt"),
        NotificationStatus::Dismissed => Some("dismissedAt"),
        NotificationStatus::Archived => Some("archivedAt"),
        NotificationStatus::Discarded => Some("discardedAt"),
        NotificationStatus::Failed => None,
    }
}
