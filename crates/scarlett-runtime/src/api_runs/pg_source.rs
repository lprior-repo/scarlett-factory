use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::follow::{
    EventSource, EventSubscription, FailureReason, ItemBody, Page, PageRequest, RunStatus,
    SourceError, StreamItem,
};
use crate::flow::store::codec;

pub struct PgEventSource {
    pool: PgPool,
}

fn lifecycle_status(body: &Value) -> Option<RunStatus> {
    if body.get("kind")?.as_str()? != "run.lifecycle" {
        return None;
    }
    parse_run_status(body.get("status")?.get("kind")?.as_str()?).ok()
}

fn parse_run_status(status: &str) -> Result<RunStatus, SourceError> {
    match status {
        "running" => Ok(RunStatus::Running),
        "success" | "succeeded" => Ok(RunStatus::Succeeded),
        "failed" => Ok(RunStatus::Failed(FailureReason::WorkflowError)),
        "cancelled" => Ok(RunStatus::Failed(FailureReason::Cancelled)),
        "halted" | "terminated" => Ok(RunStatus::Failed(FailureReason::Terminated)),
        other => Err(SourceError::Failed(format!("unknown run status: {other}"))),
    }
}

fn failed(error: sqlx::Error) -> SourceError {
    SourceError::Failed(error.to_string())
}

fn invalid_json(error: serde_json::Error) -> SourceError {
    SourceError::Failed(error.to_string())
}

async fn stream_head(pool: &PgPool, run: Uuid) -> Result<i64, SourceError> {
    let row = sqlx::query(
        "SELECT COALESCE(MAX(first_stream_seq + count - 1), 0) AS head FROM flow.run_stream WHERE run_id = $1",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .map_err(failed)?;
    row.try_get("head").map_err(failed)
}

impl PgEventSource {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn run_status(&self, run: Uuid) -> Result<RunStatus, SourceError> {
        let row = sqlx::query("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(run)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?
            .ok_or(SourceError::NotFound)?;
        let status: String = row.try_get("status").map_err(failed)?;
        parse_run_status(&status)
    }

    async fn read_records(
        &self,
        run: Uuid,
        after: u64,
        limit: usize,
    ) -> Result<(Vec<StreamItem>, i64), SourceError> {
        let rows = sqlx::query(
            "WITH head AS (\
               SELECT COALESCE(MAX(first_stream_seq + count - 1), 0) AS value \
               FROM flow.run_stream WHERE run_id = $1\
             ), page AS (\
               SELECT rs.first_stream_seq, rs.count, rs.execution, rs.first_record_seq, rs.recorded_at, r.body \
               FROM flow.run_stream rs \
               JOIN flow.record r ON r.run_id = rs.run_id AND r.execution = rs.execution \
                 AND r.first_seq = rs.first_record_seq \
               WHERE rs.run_id = $1 AND rs.first_stream_seq + rs.count - 1 > $2 \
               ORDER BY rs.first_stream_seq ASC \
               LIMIT $3\
             ) \
             SELECT head.value AS head, page.* FROM head LEFT JOIN page ON TRUE",
        )
        .bind(run)
        .bind(after as i64)
        .bind((limit + 1) as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut head = 0i64;
        let mut items = Vec::new();
        for row in rows {
            head = row.try_get("head").map_err(failed)?;
            let first_stream_seq: Option<i64> = row.try_get("first_stream_seq").map_err(failed)?;
            let Some(first_stream_seq) = first_stream_seq else {
                continue;
            };
            let count: i32 = row.try_get("count").map_err(failed)?;
            let execution: i32 = row.try_get("execution").map_err(failed)?;
            let first_record_seq: i64 = row.try_get("first_record_seq").map_err(failed)?;
            let recorded_at: DateTime<Utc> = row.try_get("recorded_at").map_err(failed)?;
            let body: Vec<u8> = row.try_get("body").map_err(failed)?;
            let records = codec::decode(&body).map_err(failed)?;
            for (offset, record) in records.iter().enumerate().take(count as usize) {
                let stream_seq = first_stream_seq + offset as i64;
                if stream_seq <= after as i64 {
                    continue;
                }
                let record_seq = first_record_seq + offset as i64;
                let body_value: Value = serde_json::from_str(&record.body).map_err(invalid_json)?;
                let item_body = match lifecycle_status(&body_value) {
                    Some(status) => ItemBody::Lifecycle { status },
                    None => ItemBody::Record {
                        execution,
                        seq: record_seq as u64,
                        origin: record.origin.clone(),
                        body: body_value,
                    },
                };
                items.push(StreamItem {
                    run,
                    seq: stream_seq as u64,
                    recorded_at,
                    body: item_body,
                });
            }
        }
        Ok((items, head))
    }
}

pub struct PgSubscription {
    pool: PgPool,
    run: Uuid,
    last_head: i64,
}

impl EventSubscription for PgSubscription {
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + '_>> {
        Box::pin(async move {
            let exists = sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1")
                .bind(self.run)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?
                .is_some();
            if !exists {
                return Err(SourceError::NotFound);
            }
            let head = stream_head(&self.pool, self.run).await?;
            if head > self.last_head {
                self.last_head = head;
            } else {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Ok(())
        })
    }
}

impl EventSource for PgEventSource {
    type Subscription = PgSubscription;

    fn subscribe(&self, run: Uuid) -> Result<Self::Subscription, SourceError> {
        Ok(PgSubscription {
            pool: self.pool.clone(),
            run,
            last_head: 0,
        })
    }

    fn read_page(
        &self,
        request: PageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Page, SourceError>> + Send + '_>> {
        Box::pin(async move {
            let status = self.run_status(request.run).await?;
            let (mut items, head) = self
                .read_records(request.run, request.after, request.limit)
                .await?;
            items.sort_by_key(|item| item.seq);
            items.dedup_by_key(|item| item.seq);
            let has_more = items.len() > request.limit;
            items.truncate(request.limit);
            Ok(Page {
                items,
                head: head as u64,
                status,
                has_more,
            })
        })
    }
}
