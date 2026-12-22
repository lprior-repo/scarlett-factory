use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures_util::stream;
use scarlett_core::contracts::js_json::write_js_value;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use tokio::time::Instant;

use super::{native_json, native_raw_json};

use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM as WORKFLOW;
const MAX_EVENTS: i32 = 65_536;
const MAX_RUN_BYTES: usize = 16 * 1024 * 1024;
const IDLE_LIMIT: Duration = Duration::from_secs(300);

pub(super) struct Journal {
    pool: PgPool,
    run_id: String,
    owner: String,
    agent_id: String,
    index: i32,
    bytes: usize,
    closed: bool,
}

impl Journal {
    pub(super) async fn open(
        resume: bool,
        pool: &PgPool,
        agent_id: &str,
        run_id: &str,
        owner: &str,
        scope: Option<(&str, &str)>,
        headers: &HeaderMap,
    ) -> Result<Self, Response> {
        let (resource, thread) = scope.unzip();
        if resume {
            let row = sqlx::query_as::<_,(i32,i64)>(r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=snapshot || '{"status":"running"}'::jsonb,"updatedAt"=now(),"updatedAtZ"=now()
                WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4
                AND snapshot->>'status'='suspended' AND "resourceId" IS NOT DISTINCT FROM $5 AND snapshot->>'threadId' IS NOT DISTINCT FROM $6
                RETURNING (snapshot->>'count')::int, (snapshot->>'bytes')::bigint"#)
                .bind(WORKFLOW).bind(run_id).bind(owner).bind(agent_id).bind(resource).bind(thread).fetch_optional(pool).await;
            return match row {
                Ok(Some((index, bytes))) => Ok(Self {
                    pool: pool.clone(),
                    run_id: run_id.to_owned(),
                    owner: owner.to_owned(),
                    agent_id: agent_id.to_owned(),
                    index,
                    bytes: bytes as usize,
                    closed: false,
                }),
                Ok(None) => Err(native_json(
                    StatusCode::CONFLICT,
                    json!({"error":"Stream is not suspended"}),
                    headers,
                )),
                Err(error) => {
                    tracing::error!(%error,"Could not resume stream journal");
                    Err(native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error resuming agent stream"}),
                        headers,
                    ))
                }
            };
        }
        let snapshot = json!({"agentId":agent_id,"owner":owner,"status":"running","threadId":thread,"resourceId":resource,"count":0});
        let result = sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt")
            VALUES ($1,$2,$3,$4,now(),now()) ON CONFLICT (workflow_name,run_id) DO NOTHING"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(resource)
        .bind(snapshot)
        .execute(pool)
        .await;
        match result {
            Ok(result) if result.rows_affected() == 1 => Ok(Self {
                pool: pool.clone(),
                run_id: run_id.to_owned(),
                owner: owner.to_owned(),
                agent_id: agent_id.to_owned(),
                index: 0,
                bytes: 0,
                closed: false,
            }),
            Ok(_) => Err(native_json(
                StatusCode::CONFLICT,
                json!({"error":"Agent run already exists"}),
                headers,
            )),
            Err(error) => {
                tracing::error!(%error,"Could not start agent stream journal");
                Err(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error starting agent stream"}),
                    headers,
                ))
            }
        }
    }

    pub(super) async fn append(
        &mut self,
        chunk: &mut String,
        status: &str,
    ) -> Result<(), sqlx::Error> {
        if self.closed || (chunk.is_empty() && status == "running") {
            return Ok(());
        }
        let mut events = Vec::new();
        let mut indexed = String::with_capacity(chunk.len());
        for frame in chunk.split("\n\n").filter(|frame| !frame.is_empty()) {
            let Some(data) = frame
                .strip_prefix("data: ")
                .filter(|data| *data != "[DONE]")
            else {
                indexed.push_str(frame);
                indexed.push_str("\n\n");
                continue;
            };
            let mut event: Value =
                serde_json::from_str(data).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
            if self.index + events.len() as i32 >= MAX_EVENTS
                || self.bytes + indexed.len() + data.len() + 32 > MAX_RUN_BYTES
            {
                self.close("overflow").await?;
                return Ok(());
            }
            if event["type"] != "abort" {
                event["index"] = json!(self.index + events.len() as i32);
            }
            encode(&mut indexed, &event);
            events.push(event);
        }
        let next = self.index + events.len() as i32;
        let inserted: Option<i32> = sqlx::query_scalar(r#"WITH advanced AS (
            UPDATE public.scarlett_workflow_snapshot SET
                snapshot=snapshot || jsonb_build_object('count',$6::int,'status',$7::text,'bytes',$9::bigint),
                "updatedAt"=now(),"updatedAtZ"=now()
            WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$4 AND snapshot->>'agentId'=$5
              AND snapshot->>'status'='running' AND (snapshot->>'count')::int=$3 RETURNING run_id
        ), appended AS (
            INSERT INTO public.scarlett_workflow_run_entries (workflow_name,run_id,seq,kind,payload)
            SELECT $1,advanced.run_id,$3 + part.ord::int - 1,'agent-event',part.event
            FROM advanced CROSS JOIN jsonb_array_elements($8::jsonb) WITH ORDINALITY AS part(event,ord)
        ) SELECT $6::int FROM advanced"#)
            .bind(WORKFLOW)
            .bind(&self.run_id)
            .bind(self.index)
            .bind(&self.owner)
            .bind(&self.agent_id)
            .bind(next)
            .bind(status)
            .bind(sqlx::types::Json(events))
            .bind((self.bytes + indexed.len()) as i64)
            .fetch_optional(&self.pool)
            .await?;
        let Some(inserted) = inserted else {
            return Err(sqlx::Error::RowNotFound);
        };
        self.index = inserted;
        self.bytes += indexed.len();
        self.closed = status != "running";
        *chunk = indexed;
        Ok(())
    }

    async fn close(&mut self, status: &str) -> Result<(), sqlx::Error> {
        close_run(&self.pool, &self.run_id, &self.owner, &self.agent_id, status).await?;
        self.closed = true;
        Ok(())
    }
}

async fn close_run(
    pool: &PgPool,
    run_id: &str,
    owner: &str,
    agent_id: &str,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{status}',to_jsonb($5::text)),
        "updatedAt"=now(),"updatedAtZ"=now() WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4 AND snapshot->>'status'='running'"#)
        .bind(WORKFLOW).bind(run_id).bind(owner).bind(agent_id).bind(status).execute(pool).await?;
    Ok(())
}

impl Drop for Journal {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        let pool = self.pool.clone();
        let run_id = std::mem::take(&mut self.run_id);
        let owner = self.owner.clone();
        let agent_id = self.agent_id.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(error) = close_run(&pool, &run_id, &owner, &agent_id, "aborted").await {
                    tracing::warn!(%error,"Could not close dropped stream journal");
                }
            });
        }
    }
}

fn encode(out: &mut String, event: &Value) {
    out.push_str("data: ");
    write_js_value(event, out);
    out.push_str("\n\n");
}

pub(super) async fn status(
    pool: &PgPool,
    agent_id: &str,
    run_id: &str,
    owner: &str,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar("SELECT (snapshot::jsonb)->>'status' = 'running' FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND (snapshot::jsonb)->>'agentId'=$3 AND (snapshot::jsonb)->>'owner'=$4")
        .bind(WORKFLOW).bind(run_id).bind(agent_id).bind(owner).fetch_optional(pool).await
}

struct Cursor {
    pool: PgPool,
    run_id: String,
    owner: String,
    agent_id: String,
    offset: i32,
    idle: Instant,
}

impl Cursor {
    async fn next(&mut self) -> Result<Option<String>, sqlx::Error> {
        loop {
            let row: Option<(String, i32, Value)> = sqlx::query_as(
                r#"SELECT (snapshot::jsonb)->>'status',((snapshot::jsonb)->>'count')::int,
                COALESCE((SELECT jsonb_agg(page.payload ORDER BY page.seq) FROM (
                    SELECT seq,payload FROM public.scarlett_workflow_run_entries
                    WHERE workflow_name=$1 AND run_id=$2 AND seq >= $5 AND kind='agent-event'
                    ORDER BY seq LIMIT 64) page),'[]'::jsonb)
                FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2
                    AND (snapshot::jsonb)->>'owner'=$3 AND (snapshot::jsonb)->>'agentId'=$4"#,
            )
            .bind(WORKFLOW)
            .bind(&self.run_id)
            .bind(&self.owner)
            .bind(&self.agent_id)
            .bind(self.offset)
            .fetch_optional(&self.pool)
            .await?;
            let Some((status, count, events)) = row else {
                return Err(sqlx::Error::RowNotFound);
            };
            if let Some(events) = events.as_array().filter(|events| !events.is_empty()) {
                let mut output = String::new();
                for event in events {
                    encode(&mut output, event);
                }
                self.offset += events.len() as i32;
                self.idle = Instant::now() + IDLE_LIMIT;
                return Ok(Some(output));
            }
            if status != "running" || Instant::now() >= self.idle {
                return Ok(None);
            }
            if self.offset < count {
                return Err(sqlx::Error::RowNotFound);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

pub(super) fn observe(
    pool: &PgPool,
    run_id: String,
    owner: &str,
    agent_id: &str,
    offset: i32,
    headers: &HeaderMap,
) -> Response {
    let cursor = Cursor {
        pool: pool.clone(),
        run_id,
        owner: owner.to_owned(),
        agent_id: agent_id.to_owned(),
        offset,
        idle: Instant::now() + IDLE_LIMIT,
    };
    let chunks = stream::try_unfold(cursor, |mut cursor| async move {
        let chunk = cursor.next().await.map_err(|error| {
            tracing::warn!(%error,"Agent stream replay failed");
            std::io::Error::other("Agent stream replay failed")
        })?;
        Ok::<_, std::io::Error>(chunk.map(|chunk| (chunk, cursor)))
    });
    let mut response = native_raw_json(StatusCode::OK, Body::from_stream(chunks), headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response
}

#[cfg(test)]
#[path = "factory-agent-lifecycle-runtime-tests.rs"]
mod tests;
