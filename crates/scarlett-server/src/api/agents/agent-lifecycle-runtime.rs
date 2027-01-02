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

use super::{agent_subscribe::lease, native_json, native_raw_json};

use scarlett_runtime::pg::memory_api::MemoryScope;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM as WORKFLOW;
const MAX_EVENTS: i32 = 65_536;
const MAX_RUN_BYTES: usize = 16 * 1024 * 1024;
const IDLE_LIMIT: Duration = Duration::from_secs(300);

pub(crate) struct Journal {
    pool: PgPool,
    tenant: MemoryScope,
    run_id: String,
    owner: String,
    agent_id: String,
    index: i32,
    bytes: usize,
    /// Counts the resumes, so a holder that was replaced cannot append to or close the run.
    epoch: i32,
    closed: bool,
    truncated: bool,
    committed: bool,
    lease: Option<lease::HeldLease>,
}

/// The claim on a run id, taken at the last moment before the run's first model call. Work that
/// fails earlier leaves the id free for a retry.
pub(super) struct Claim<'a> {
    pub(super) resume: bool,
    pub(super) pool: &'a PgPool,
    pub(super) agent_id: &'a str,
    pub(super) run_id: &'a str,
    pub(super) owner: &'a str,
    pub(super) scope: Option<(&'a str, &'a str)>,
    pub(super) tenant: &'a MemoryScope,
    pub(super) headers: &'a HeaderMap,
    pub(super) journal: Option<Journal>,
}

impl Claim<'_> {
    pub(super) async fn take(&mut self) -> Result<(), Response> {
        if self.journal.is_none() {
            self.journal = Some(self.open().await?);
        }
        Ok(())
    }

    pub(super) fn lease(&self) -> Option<lease::ThreadLease> {
        self.journal.as_ref()?.lease.as_ref().map(|held| held.lease.clone())
    }

    pub(super) async fn mark_memory_in(&self, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<(), sqlx::Error> {
        let journal = self.journal.as_ref().ok_or(sqlx::Error::RowNotFound)?;
        let updated = sqlx::query("UPDATE public.scarlett_workflow_snapshot SET snapshot=snapshot || '{\"memoryCommitted\":true}'::jsonb WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'orgId'=$3 AND snapshot->>'projectId'=$4 AND snapshot->>'status'='running' AND COALESCE((snapshot->>'epoch')::int,0)=$5")
            .bind(WORKFLOW).bind(&journal.run_id).bind(journal.tenant.org_id())
            .bind(journal.tenant.project_id().to_string()).bind(journal.epoch)
            .execute(&mut **tx).await?;
        if updated.rows_affected() != 1 { return Err(sqlx::Error::RowNotFound); }
        Ok(())
    }

    pub(super) async fn into_journal(mut self) -> Result<Journal, Response> {
        match self.journal.take() {
            Some(journal) => Ok(journal),
            None => self.open().await,
        }
    }

    async fn open(&self) -> Result<Journal, Response> {
        Journal::open(
            self.resume,
            self.pool,
            self.agent_id,
            self.run_id,
            self.owner,
            self.scope,
            self.tenant,
            self.headers,
        )
        .await
    }
}

pub(super) struct AppendPlan {
    run_id: String,
    owner: String,
    agent_id: String,
    base_index: i32,
    base_bytes: usize,
    next_index: i32,
    next_bytes: usize,
    events: Vec<Value>,
    frame: String,
    status: String,
    truncated: bool,
    noop: bool,
}

impl AppendPlan {
    pub(super) fn frame(&self) -> &str {
        &self.frame
    }

    pub(super) fn is_truncated(&self) -> bool {
        self.truncated
    }

    pub(super) fn next_index(&self) -> i32 {
        self.next_index
    }

    pub(super) fn status(&self) -> &str {
        &self.status
    }
}

impl Journal {
    pub(crate) async fn open(
        resume: bool,
        pool: &PgPool,
        agent_id: &str,
        run_id: &str,
        owner: &str,
        scope: Option<(&str, &str)>,
        tenant: &MemoryScope,
        headers: &HeaderMap,
    ) -> Result<Self, Response> {
        let mut tx = pool.begin().await.map_err(|error| {
            tracing::error!(%error, "Could not begin agent stream journal transaction");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error starting agent stream"}),
                headers,
            )
        })?;
        let mut journal = Self::claim_snapshot(
            pool, &mut tx, resume, agent_id, run_id, owner, scope, tenant, headers,
        )
        .await?;
        let acquired = if let Some((resource, thread)) = scope {
            match lease::acquire_scoped_in(
                pool,
                &mut tx,
                (tenant.org_id(), tenant.project_id()),
                agent_id,
                Some(resource),
                thread,
                run_id,
            )
            .await
            {
                Ok(acquired) => Some(acquired),
                Err(lease::LeaseError::Conflict) => {
                    journal.closed = true;
                    return Err(native_json(
                        StatusCode::CONFLICT,
                        json!({"error":"Thread already has an active run"}),
                        headers,
                    ));
                }
                Err(lease::LeaseError::Database) => {
                    journal.closed = true;
                    return Err(native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Could not acquire thread lease"}),
                        headers,
                    ));
                }
            }
        } else {
            None
        };
        if let Err(error) = tx.commit().await {
            journal.closed = true;
            tracing::error!(%error, "Could not commit agent stream journal lease");
            return Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error starting agent stream"}),
                headers,
            ));
        }
        journal.committed = true;
        journal.lease = acquired.map(|lease| lease::HeldLease::track(lease, None));
        Ok(journal)
    }

    async fn claim_snapshot(
        pool: &PgPool,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        resume: bool,
        agent_id: &str,
        run_id: &str,
        owner: &str,
        scope: Option<(&str, &str)>,
        tenant: &MemoryScope,
        headers: &HeaderMap,
    ) -> Result<Self, Response> {
        let (resource, thread) = scope.unzip();
        if resume {
            let row = sqlx::query_as::<_,(i32,i64,bool,i32)>(r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=snapshot || jsonb_build_object('status','running','epoch',COALESCE((snapshot->>'epoch')::int,0)+1),"updatedAt"=now(),"updatedAtZ"=now()
                WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4
                AND snapshot->>'status'='suspended' AND COALESCE(snapshot->>'replayTruncated'='true',false)=false
                AND (snapshot->>'count')::int BETWEEN 0 AND 65536
                AND COALESCE((snapshot->>'bytes')::bigint,0) BETWEEN 0 AND 16777216
                AND "resourceId" IS NOT DISTINCT FROM $5 AND snapshot->>'threadId' IS NOT DISTINCT FROM $6
                AND snapshot->>'orgId'=$7 AND snapshot->>'projectId'=$8
                RETURNING (snapshot->>'count')::int, (snapshot->>'bytes')::bigint, COALESCE(snapshot->>'replayTruncated'='true',false), (snapshot->>'epoch')::int"#)
                .bind(WORKFLOW).bind(run_id).bind(owner).bind(agent_id).bind(resource).bind(thread)
                .bind(tenant.org_id()).bind(tenant.project_id().to_string()).fetch_optional(&mut **tx).await;
            return match row {
                Ok(Some((index, bytes, truncated, epoch)))
                    if (0..=MAX_EVENTS).contains(&index)
                        && (0..=MAX_RUN_BYTES as i64).contains(&bytes) =>
                {
                    Ok(Self {
                        pool: pool.clone(),
                        tenant: tenant.clone(),
                        run_id: run_id.to_owned(),
                        owner: owner.to_owned(),
                        agent_id: agent_id.to_owned(),
                        index,
                        bytes: bytes as usize,
                        epoch,
                        closed: truncated,
                        truncated,
                        committed: false,
                        lease: None,
                    })
                }
                Ok(Some(_)) => Err(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Invalid agent stream journal limits"}),
                    headers,
                )),
                Ok(None) => Err(native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Run not found"}),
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
        let snapshot = json!({"agentId":agent_id,"owner":owner,"status":"running","threadId":thread,"resourceId":resource,"count":0,"orgId":tenant.org_id(),"projectId":tenant.project_id().to_string()});
        let result = sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,"resourceId",snapshot,"createdAt","updatedAt")
            VALUES ($1,$2,$3,$4,now(),now()) ON CONFLICT (workflow_name,run_id) DO NOTHING"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(resource)
        .bind(snapshot)
        .execute(&mut **tx)
        .await;
        match result {
            Ok(result) if result.rows_affected() == 1 => Ok(Self {
                pool: pool.clone(),
                tenant: tenant.clone(),
                run_id: run_id.to_owned(),
                owner: owner.to_owned(),
                agent_id: agent_id.to_owned(),
                index: 0,
                bytes: 0,
                epoch: 0,
                closed: false,
                truncated: false,
                committed: false,
                lease: None,
            }),
            Ok(_) => match sqlx::query_as::<_, (Option<String>, Option<String>)>(
                "SELECT (snapshot::jsonb)->>'orgId', (snapshot::jsonb)->>'projectId' \
                 FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2",
            )
            .bind(WORKFLOW)
            .bind(run_id)
            .fetch_optional(&mut **tx)
            .await
            {
                Ok(Some((Some(org), Some(saved))))
                    if org == tenant.org_id() && saved == tenant.project_id().to_string() =>
                {
                    Err(already_exists(headers))
                }
                Ok(Some(_)) => Err(foreign_run_id(headers)),
                Ok(None) => Err(already_exists(headers)),
                Err(error) => {
                    tracing::error!(%error, "Could not check the agent run id");
                    Err(native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Error starting agent run"}),
                        headers,
                    ))
                }
            },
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

    /// Answers a request whose run id was used before, whatever it asked for then. The check runs
    /// before anything is written for the request; `open` settles a race between two of them.
    pub(super) async fn refuse_used(
        pool: &PgPool,
        run_id: &str,
        tenant: &MemoryScope,
        headers: &HeaderMap,
    ) -> Option<Response> {
        let project = tenant.project_id().to_string();
        let used = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT (snapshot::jsonb)->>'orgId', (snapshot::jsonb)->>'projectId' \
             FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2",
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .fetch_optional(pool)
        .await;
        match used {
            Ok(None) => None,
            Ok(Some((Some(org), Some(saved)))) if org == tenant.org_id() && saved == project => {
                Some(already_exists(headers))
            }
            Ok(Some(_)) => Some(foreign_run_id(headers)),
            Err(error) => {
                tracing::error!(%error, "Could not check the agent run id");
                Some(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error starting agent run"}),
                    headers,
                ))
            }
        }
    }

    /// Frees the id of a run that failed before any event or model call. When that fails too, the
    /// run is closed like any other dropped one and its id stays used.
    pub(super) async fn release(mut self) {
        drop(self.lease.take());
        let released = sqlx::query(
            "DELETE FROM public.scarlett_workflow_snapshot \
             WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 \
               AND snapshot->>'agentId'=$4 AND snapshot->>'status'='running' \
               AND (snapshot->>'count')::int=0 AND snapshot->>'memoryCommitted' IS DISTINCT FROM 'true'
               AND snapshot->>'orgId'=$5 AND snapshot->>'projectId'=$6",
        )
        .bind(WORKFLOW)
        .bind(&self.run_id)
        .bind(&self.owner)
        .bind(&self.agent_id)
        .bind(self.tenant.org_id())
        .bind(self.tenant.project_id().to_string())
        .execute(&self.pool)
        .await;
        match released {
            Ok(_) => self.closed = true,
            Err(error) => tracing::warn!(%error, "Could not release an unused agent run id"),
        }
    }

    /// Records how a run without events ended. Its answer is already known, so a failed write is
    /// only logged: the run id stays used either way.
    pub(super) async fn settle(&mut self, status: &str) {
        if let Err(error) = self.append(&mut String::new(), status).await {
            tracing::warn!(%error, "Could not record the end of an agent run");
        }
    }

    pub(super) fn prepare_append(
        &self,
        chunk: &str,
        status: &str,
    ) -> Result<AppendPlan, sqlx::Error> {
        if self.closed {
            return Err(sqlx::Error::Protocol(
                "Agent event journal is closed".to_owned(),
            ));
        }
        if chunk.is_empty() && status == "running" {
            return Ok(AppendPlan {
                run_id: self.run_id.clone(),
                owner: self.owner.clone(),
                agent_id: self.agent_id.clone(),
                base_index: self.index,
                base_bytes: self.bytes,
                next_index: self.index,
                next_bytes: self.bytes,
                events: Vec::new(),
                frame: chunk.to_owned(),
                status: status.to_owned(),
                truncated: false,
                noop: true,
            });
        }
        let mut events = Vec::new();
        let mut indexed = String::with_capacity(chunk.len().min(MAX_RUN_BYTES));
        let mut truncated = false;
        let mut saw_done = false;
        for frame in chunk.split("\n\n").filter(|frame| !frame.is_empty()) {
            if frame == "data: [DONE]" {
                saw_done = true;
                continue;
            }
            if !frame.starts_with("data: ") && frame.len() > MAX_RUN_BYTES {
                truncated = true;
                break;
            }
            let Some(data) = frame.strip_prefix("data: ") else {
                let frame_bytes = frame.len().checked_add(2);
                if frame_bytes
                    .and_then(|bytes| self.bytes.checked_add(indexed.len())?.checked_add(bytes))
                    .is_none_or(|bytes| bytes > MAX_RUN_BYTES)
                {
                    truncated = true;
                    break;
                }
                let old_len = indexed.len();
                indexed.push_str(frame);
                indexed.push_str("\n\n");
                if self.exceeds_byte_limit(indexed.len()) {
                    indexed.truncate(old_len);
                    truncated = true;
                    break;
                }
                continue;
            };
            if data
                .len()
                .checked_add(32)
                .and_then(|bytes| self.bytes.checked_add(indexed.len())?.checked_add(bytes))
                .is_none_or(|bytes| bytes > MAX_RUN_BYTES)
            {
                truncated = true;
                break;
            }
            let mut event: Value =
                serde_json::from_str(data).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
            let event_offset = i32::try_from(events.len()).map_err(|_| {
                sqlx::Error::Protocol("Agent event journal index overflow".to_owned())
            })?;
            let Some(index) = self.index.checked_add(event_offset) else {
                truncated = true;
                break;
            };
            if index >= MAX_EVENTS {
                truncated = true;
                break;
            }
            if event["type"] != "abort" {
                event["index"] = json!(index);
            }
            let old_len = indexed.len();
            encode(&mut indexed, &event);
            if self.exceeds_byte_limit(indexed.len()) {
                indexed.truncate(old_len);
                truncated = true;
                break;
            }
            events.push(event);
        }
        let event_count = i32::try_from(events.len())
            .map_err(|_| sqlx::Error::Protocol("Agent event journal index overflow".to_owned()))?;
        let next_index = self.index.checked_add(event_count).ok_or_else(|| {
            sqlx::Error::Protocol("Agent event journal index overflow".to_owned())
        })?;
        if saw_done {
            let done_bytes = "data: [DONE]\n\n";
            if !truncated
                && indexed
                    .len()
                    .checked_add(done_bytes.len())
                    .is_some_and(|len| !self.exceeds_byte_limit(len))
            {
                indexed.push_str(done_bytes);
            } else {
                truncated = true;
            }
        }
        let next_bytes = self
            .bytes
            .checked_add(indexed.len())
            .filter(|bytes| *bytes <= MAX_RUN_BYTES)
            .ok_or_else(|| {
                sqlx::Error::Protocol("Agent event journal byte limit exceeded".to_owned())
            })?;
        Ok(AppendPlan {
            run_id: self.run_id.clone(),
            owner: self.owner.clone(),
            agent_id: self.agent_id.clone(),
            base_index: self.index,
            base_bytes: self.bytes,
            next_index,
            next_bytes,
            events,
            frame: indexed,
            status: if truncated { "failed" } else { status }.to_owned(),
            truncated,
            noop: false,
        })
    }

    fn exceeds_byte_limit(&self, appended_bytes: usize) -> bool {
        self.bytes
            .checked_add(appended_bytes)
            .is_none_or(|total| total > MAX_RUN_BYTES)
    }

    pub(super) fn lease(&self) -> Option<lease::ThreadLease> {
        self.lease.as_ref().map(|held| held.lease.clone())
    }

    pub(super) async fn append_in(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        plan: &AppendPlan,
    ) -> Result<(), sqlx::Error> {
        if plan.noop {
            return Ok(());
        }
        if let Some(lease) = &self.lease {
            lease::renew_in(tx, &lease.lease).await?;
        }
        if plan.run_id != self.run_id
            || plan.owner != self.owner
            || plan.agent_id != self.agent_id
            || plan.base_index != self.index
            || plan.base_bytes != self.bytes
            || self.closed
        {
            return Err(sqlx::Error::Protocol(
                "Agent event journal append plan is stale".to_owned(),
            ));
        }
        if let Some(lease) = &self.lease {
            super::agent_subscribe::lease::renew_in(tx, &lease.lease).await?;
        }
        let inserted: Option<i32> = sqlx::query_scalar(r#"WITH advanced AS (
            UPDATE public.scarlett_workflow_snapshot SET
                snapshot=snapshot || jsonb_build_object('count',$6::int,'status',$7::text,'bytes',$9::bigint)
                    || CASE WHEN $10::boolean THEN '{"replayTruncated":true}'::jsonb ELSE '{}'::jsonb END,
                "updatedAt"=now(),"updatedAtZ"=now()
            WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$4 AND snapshot->>'agentId'=$5
              AND snapshot->>'status'='running' AND (snapshot->>'count')::int=$3
              AND COALESCE((snapshot->>'epoch')::int,0)=$11
              AND snapshot->>'orgId'=$12 AND snapshot->>'projectId'=$13 RETURNING run_id
        ), appended AS (
            INSERT INTO public.scarlett_workflow_run_entries (workflow_name,run_id,seq,kind,payload)
            SELECT $1,advanced.run_id,$3 + part.ord::int - 1,'agent-event',part.event || jsonb_build_object('journaledAt', floor(extract(epoch from now()) * 1000)::bigint)
            FROM advanced CROSS JOIN jsonb_array_elements($8::jsonb) WITH ORDINALITY AS part(event,ord)
        ) SELECT $6::int FROM advanced"#)
            .bind(WORKFLOW)
            .bind(&self.run_id)
            .bind(plan.base_index)
            .bind(&self.owner)
            .bind(&self.agent_id)
            .bind(plan.next_index)
            .bind(&plan.status)
            .bind(sqlx::types::Json(&plan.events))
            .bind(plan.next_bytes as i64)
            .bind(plan.truncated)
            .bind(self.epoch)
            .bind(self.tenant.org_id())
            .bind(self.tenant.project_id().to_string())
            .fetch_optional(&mut **tx)
            .await?;
        if inserted.is_none() {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    pub(super) fn commit_append(&mut self, plan: AppendPlan) -> Result<(), sqlx::Error> {
        if plan.run_id != self.run_id
            || plan.owner != self.owner
            || plan.agent_id != self.agent_id
            || plan.base_index != self.index
            || plan.base_bytes != self.bytes
            || self.closed
        {
            return Err(sqlx::Error::Protocol(
                "Agent event journal append plan is stale".to_owned(),
            ));
        }
        self.index = plan.next_index;
        self.bytes = plan.next_bytes;
        self.closed = plan.status != "running";
        self.truncated = plan.truncated;
        Ok(())
    }

    pub(crate) async fn append(
        &mut self,
        chunk: &mut String,
        status: &str,
    ) -> Result<(), sqlx::Error> {
        if self.closed {
            return if self.truncated {
                Err(sqlx::Error::Protocol(
                    "Agent event journal limit exceeded".to_owned(),
                ))
            } else {
                Ok(())
            };
        }
        let plan = self.prepare_append(chunk, status)?;
        if plan.noop {
            *chunk = plan.frame;
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        self.append_in(&mut tx, &plan).await?;
        tx.commit().await?;
        let truncated = plan.is_truncated();
        *chunk = plan.frame.clone();
        self.commit_append(plan)?;
        if truncated {
            Err(sqlx::Error::Protocol(
                "Agent event journal limit exceeded".to_owned(),
            ))
        } else {
            Ok(())
        }
    }
}

fn foreign_run_id(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":"Run id can't be used"}),
        headers,
    )
}

fn already_exists(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":"Agent run already exists"}),
        headers,
    )
}

async fn close_run(
    pool: &PgPool,
    tenant: &MemoryScope,
    run_id: &str,
    owner: &str,
    agent_id: &str,
    epoch: i32,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE public.scarlett_workflow_snapshot SET snapshot=jsonb_set(snapshot,'{status}',to_jsonb($5::text)),
        "updatedAt"=now(),"updatedAtZ"=now() WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'owner'=$3 AND snapshot->>'agentId'=$4 AND snapshot->>'status'='running'
        AND COALESCE((snapshot->>'epoch')::int,0)=$6
        AND snapshot->>'orgId'=$7 AND snapshot->>'projectId'=$8"#)
        .bind(WORKFLOW).bind(run_id).bind(owner).bind(agent_id).bind(status).bind(epoch)
        .bind(tenant.org_id()).bind(tenant.project_id().to_string()).execute(pool).await?;
    Ok(())
}

impl Drop for Journal {
    fn drop(&mut self) {
        let lease = self.lease.take();
        if !self.committed || (self.closed && lease.is_none()) {
            return;
        }
        let pool = self.pool.clone();
        let tenant = self.tenant.clone();
        let run_id = std::mem::take(&mut self.run_id);
        let owner = self.owner.clone();
        let agent_id = self.agent_id.clone();
        let epoch = self.epoch;
        let closed = self.closed;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if !closed
                    && let Err(error) =
                        close_run(&pool, &tenant, &run_id, &owner, &agent_id, epoch, "aborted")
                            .await
                {
                    tracing::warn!(%error,"Could not close dropped stream journal");
                }
                drop(lease);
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
    tenant: &MemoryScope,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar("SELECT (snapshot::jsonb)->>'status' = 'running' FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2 AND (snapshot::jsonb)->>'agentId'=$3 AND (snapshot::jsonb)->>'owner'=$4 AND (snapshot::jsonb)->>'orgId'=$5 AND (snapshot::jsonb)->>'projectId'=$6")
        .bind(WORKFLOW).bind(run_id).bind(agent_id).bind(owner)
        .bind(tenant.org_id()).bind(tenant.project_id().to_string()).fetch_optional(pool).await
}

struct Cursor {
    pool: PgPool,
    tenant: MemoryScope,
    run_id: String,
    owner: String,
    agent_id: String,
    offset: f64,
    unnumbered_seq: Option<i32>,
    idle: Instant,
    truncation_reported: bool,
    closed: bool,
}

fn terminal_event(row: &Value, status: &str) -> bool {
    let event = &row["event"];
    match event.get("type").and_then(Value::as_str) {
        Some("abort") => true,
        Some("finish") => {
            event
                .pointer("/payload/finishReason")
                .and_then(Value::as_str)
                != Some("suspended")
                || status == "suspended"
        }
        Some("error") => status == "failed",
        _ => false,
    }
}

impl Cursor {
    async fn next(&mut self) -> Result<Option<String>, sqlx::Error> {
        loop {
            if self.closed {
                return Ok(None);
            }
            let row: Option<(String, i32, bool, Value)> = sqlx::query_as(
                r#"SELECT (snapshot::jsonb)->>'status',((snapshot::jsonb)->>'count')::int,
                COALESCE((snapshot::jsonb)->>'replayTruncated'='true',false),
                COALESCE((SELECT jsonb_agg(jsonb_build_object('seq',page.seq,'event',page.payload) ORDER BY page.ordering,page.position,page.unnumbered_position) FROM (
                    SELECT seq,payload,0 AS ordering,(payload->>'index')::float8 AS position,0 AS unnumbered_position
                    FROM public.scarlett_workflow_run_entries
                    WHERE workflow_name=$1 AND run_id=$2 AND kind='agent-event'
                      AND payload->>'index' IS NOT NULL AND (payload->>'index')::float8 >= $5::float8
                      AND EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot parent
                        WHERE parent.workflow_name=$1 AND parent.run_id=$2
                          AND (parent.snapshot::jsonb)->>'orgId'=$7 AND (parent.snapshot::jsonb)->>'projectId'=$8)
                    UNION ALL
                    SELECT seq,payload,1,NULL::float8,seq FROM public.scarlett_workflow_run_entries
                    WHERE workflow_name=$1 AND run_id=$2 AND kind='agent-event'
                      AND payload->>'index' IS NULL AND ($6::int IS NULL OR seq > $6::int)
                      AND EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot parent
                        WHERE parent.workflow_name=$1 AND parent.run_id=$2
                          AND (parent.snapshot::jsonb)->>'orgId'=$7 AND (parent.snapshot::jsonb)->>'projectId'=$8)
                    ORDER BY ordering,position,unnumbered_position LIMIT 64) page),'[]'::jsonb)
                FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2
                    AND (snapshot::jsonb)->>'owner'=$3 AND (snapshot::jsonb)->>'agentId'=$4
                    AND (snapshot::jsonb)->>'orgId'=$7 AND (snapshot::jsonb)->>'projectId'=$8"#,
            )
            .bind(WORKFLOW)
            .bind(&self.run_id)
            .bind(&self.owner)
            .bind(&self.agent_id)
            .bind(self.offset)
            .bind(self.unnumbered_seq)
            .bind(self.tenant.org_id())
            .bind(self.tenant.project_id().to_string())
            .fetch_optional(&self.pool)
            .await?;
            let Some((status, count, truncated, events)) = row else {
                return Err(sqlx::Error::RowNotFound);
            };
            if let Some(events) = events.as_array().filter(|events| !events.is_empty()) {
                let terminal = events.iter().position(|row| terminal_event(row, &status));
                let events = terminal.map_or(events.as_slice(), |index| &events[..=index]);
                let mut output = String::new();
                self.offset = events
                    .iter()
                    .filter_map(|row| row["event"].get("index")?.as_f64())
                    .max_by(f64::total_cmp)
                    .map_or(self.offset, |index| index + 1.0);
                self.unnumbered_seq = events
                    .iter()
                    .filter(|row| row["event"].get("index").is_none())
                    .filter_map(|row| row["seq"].as_i64())
                    .max()
                    .and_then(|seq| i32::try_from(seq).ok())
                    .or(self.unnumbered_seq);
                self.closed = terminal.is_some();
                for row in events {
                    let mut event = row["event"].clone();
                    if let Some(object) = event.as_object_mut() {
                        object.remove("journaledAt");
                    }
                    encode(&mut output, &event);
                }
                self.idle = Instant::now() + IDLE_LIMIT;
                return Ok(Some(output));
            }
            if truncated && self.offset >= f64::from(count) && !self.truncation_reported {
                self.truncation_reported = true;
                let event = json!({"type":"error","runId":self.run_id,"from":"AGENT","payload":{"error":"Agent event journal limit exceeded"}});
                let mut output = String::new();
                encode(&mut output, &event);
                return Ok(Some(output));
            }
            if self.offset < f64::from(count) {
                return Err(sqlx::Error::RowNotFound);
            }
            if !matches!(status.as_str(), "running" | "resuming") || Instant::now() >= self.idle {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

pub(super) fn observe(
    pool: &PgPool,
    tenant: &MemoryScope,
    run_id: String,
    owner: &str,
    agent_id: &str,
    offset: f64,
    headers: &HeaderMap,
) -> Response {
    let cursor = Cursor {
        pool: pool.clone(),
        tenant: tenant.clone(),
        run_id,
        owner: owner.to_owned(),
        agent_id: agent_id.to_owned(),
        offset,
        unnumbered_seq: None,
        idle: Instant::now() + IDLE_LIMIT,
        truncation_reported: false,
        closed: false,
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
#[path = "agent-lifecycle-runtime-tests.rs"]
mod tests;
