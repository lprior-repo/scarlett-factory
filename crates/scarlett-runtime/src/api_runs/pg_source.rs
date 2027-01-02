use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::follow::{
    EventSource, EventSubscription, ItemBody, SourceError, StreamItem, StreamPage,
    StreamPageRequest,
};
use super::{RunStatus, Scope, status};
use crate::flow::store::codec;

pub struct PgEventSource {
    pool: PgPool,
    scope: Scope,
}

fn lifecycle_status(body: &Value) -> Option<RunStatus> {
    if body.get("kind")?.as_str()? != "run.lifecycle" {
        return None;
    }
    parse_run_status(body.get("status")?.get("kind")?.as_str()?).ok()
}

fn parse_run_status(status: &str) -> Result<RunStatus, SourceError> {
    status::from_flow(status).map_err(|error| SourceError::Failed(error.to_string()))
}

fn failed(error: sqlx::Error) -> SourceError {
    SourceError::Failed(error.to_string())
}

fn invalid_json(error: serde_json::Error) -> SourceError {
    SourceError::Failed(error.to_string())
}

async fn stream_head(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<i64, SourceError> {
    let row = sqlx::query(
        "SELECT f.stream_head AS head FROM public.scarlett_api_runs m
         JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
         WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run)
    .fetch_one(pool)
    .await
    .map_err(failed)?;
    row.try_get("head").map_err(failed)
}

impl PgEventSource {
    pub fn new(pool: PgPool, scope: Scope) -> Self {
        Self { pool, scope }
    }

    async fn run_status(&self, run: Uuid) -> Result<RunStatus, SourceError> {
        let row = sqlx::query(
            "SELECT f.status FROM public.scarlett_api_runs m
             JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
             WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
        )
        .bind(self.scope.org())
        .bind(self.scope.project())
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
            "WITH scoped_run AS (\
               SELECT m.run_id, f.stream_head FROM public.scarlett_api_runs m \
               JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id \
               WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3\
             ), head AS (\
               SELECT COALESCE(MAX(stream_head), 0) AS value FROM scoped_run\
             ), page AS (\
               SELECT rs.first_stream_seq, rs.count, rs.execution, rs.first_record_seq, rs.record_offset, rs.recorded_at, r.body, NULL::jsonb AS checkpoint \
               FROM scoped_run s \
               JOIN flow.run_stream rs ON rs.run_id = s.run_id \
               JOIN flow.record r ON r.run_id = rs.run_id AND r.execution = rs.execution \
                 AND r.first_seq = rs.first_record_seq \
               WHERE rs.first_stream_seq + rs.count - 1 > $4 \
               UNION ALL \
               SELECT p.stream_seq, 1, p.execution, 0::bigint, 0, c.recorded_at, NULL::bytea, \
                      jsonb_build_object('kind','stage.checkpoint','firing',p.firing,'attempt',p.attempt,'checkpoint_sha',c.checkpoint_sha,'branch',c.branch) \
               FROM scoped_run s JOIN flow.run_stream_checkpoint p ON p.run_id=s.run_id \
               JOIN public.scarlett_api_run_stage_checkpoints c ON c.run_id=p.run_id AND c.execution=p.execution AND c.firing=p.firing AND c.attempt=p.attempt \
               JOIN public.scarlett_api_runs m ON m.run_id=c.run_id AND m.org=c.org AND m.project_id=c.project_id \
               WHERE p.stream_seq > $4 \
               ORDER BY first_stream_seq ASC \
               LIMIT $5\
             ) \
             SELECT head.value AS head, page.* FROM head LEFT JOIN page ON TRUE",
        )
        .bind(self.scope.org())
        .bind(self.scope.project())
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
            let checkpoint: Option<Value> = row.try_get("checkpoint").map_err(failed)?;
            if let Some(body) = checkpoint {
                items.push(StreamItem { run, seq: first_stream_seq as u64, recorded_at, body: ItemBody::Record {
                    execution, seq: 0, origin: "checkpoint".into(), body,
                }});
                continue;
            }
            let body: Vec<u8> = row.try_get("body").map_err(failed)?;
            let records = codec::decode(&body).map_err(failed)?;
            let record_offset: i32 = row.try_get("record_offset").map_err(failed)?;
            for (offset, record) in records.iter().skip(record_offset as usize).take(count as usize).enumerate() {
                let stream_seq = first_stream_seq + offset as i64;
                if stream_seq <= after as i64 {
                    continue;
                }
                let record_seq = first_record_seq + i64::from(record_offset) + offset as i64;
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
        let notices = sqlx::query(
            "SELECT n.stream_seq,n.recorded_at,n.path,n.size_bytes,n.limit_bytes,f.execution
             FROM public.scarlett_artifact_size_notices n
             JOIN public.scarlett_api_runs a ON a.run_id=n.run_id
             JOIN flow.run f ON f.run_id=a.run_id AND f.project_id=a.project_id
             WHERE a.org=$1 AND a.project_id=$2 AND a.run_id=$3 AND n.stream_seq>$4
             ORDER BY n.stream_seq LIMIT $5",
        ).bind(self.scope.org()).bind(self.scope.project()).bind(run)
            .bind(after as i64).bind((limit + 1) as i64)
            .fetch_all(&self.pool).await.map_err(failed)?;
        for row in notices {
            let seq: i64 = row.try_get("stream_seq").map_err(failed)?;
            let path: String = row.try_get("path").map_err(failed)?;
            let size: i64 = row.try_get("size_bytes").map_err(failed)?;
            let limit: i64 = row.try_get("limit_bytes").map_err(failed)?;
            items.push(StreamItem {
                run, seq: seq as u64, recorded_at: row.try_get("recorded_at").map_err(failed)?,
                body: ItemBody::Record {
                    execution: row.try_get("execution").map_err(failed)?, seq: seq as u64,
                    origin: "artifact".into(),
                    body: serde_json::json!({"kind":"warning", "level":"warn",
                        "code":"artifact_size_limit_exceeded",
                        "message":super::artifact_notices::message(&path, size, limit)}),
                },
            });
        }
        Ok((items, head))
    }
}

pub struct PgSubscription {
    pool: PgPool,
    scope: Scope,
    run: Uuid,
    last_head: i64,
}

impl EventSubscription for PgSubscription {
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + '_>> {
        Box::pin(async move {
            let exists = sqlx::query(
                "SELECT 1 FROM public.scarlett_api_runs m
                 JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
                 WHERE m.org = $1 AND m.project_id = $2 AND m.run_id = $3",
            )
            .bind(self.scope.org())
            .bind(self.scope.project())
            .bind(self.run)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?
            .is_some();
            if !exists {
                return Err(SourceError::NotFound);
            }
            let head = stream_head(&self.pool, &self.scope, self.run).await?;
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
            scope: self.scope.clone(),
            run,
            last_head: 0,
        })
    }

    fn read_page(
        &self,
        request: StreamPageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<StreamPage, SourceError>> + Send + '_>> {
        Box::pin(async move {
            let status = self.run_status(request.run).await?;
            let (mut items, head) = self
                .read_records(request.run, request.after, request.limit)
                .await?;
            items.sort_by_key(|item| item.seq);
            items.dedup_by_key(|item| item.seq);
            let has_more = items.len() > request.limit;
            items.truncate(request.limit);
            Ok(StreamPage {
                items,
                head: head as u64,
                status,
                has_more,
            })
        })
    }
}
