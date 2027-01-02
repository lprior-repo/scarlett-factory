use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

use super::{History, Target, message_ids};
use scarlett_core::contracts::js_json::write_js_value;
use scarlett_runtime::pg::workflow_history_import::NATIVE_AGENT_STREAM;

const POLL: Duration = Duration::from_millis(100);
const HEARTBEAT: Duration = Duration::from_secs(25);
const RUN_PAGE: usize = 64;
const EVENT_PAGE: i64 = 64;
const HEARTBEAT_FRAME: &str = ": heartbeat\n\n";

pub(super) struct Subscription {
    target: Target,
    boundary: chrono::DateTime<chrono::Utc>,
    live_only: bool,
    history_ids: HashSet<String>,
    runs: Vec<RunState>,
    run_cursor: Option<(chrono::DateTime<chrono::Utc>, String)>,
    runs_exhausted: bool,
    next_run: usize,
    pending: VecDeque<String>,
}

struct RunState {
    run_id: String,
    cursor: Option<i32>,
    epoch: i32,
    status_epoch: i32,
    last_status: Option<String>,
    skip_events: bool,
    done: bool,
}

struct Snapshot {
    status: String,
    count: i32,
    epoch: i32,
}

struct RunPoll {
    events: Option<String>,
    status: Option<String>,
    done: bool,
    more: bool,
}

impl Subscription {
    pub(super) async fn new(
        target: Target,
        boundary: chrono::DateTime<chrono::Utc>,
        history: Option<History>,
    ) -> Result<Self, sqlx::Error> {
        let live_only = history.is_none();
        let history_ids = history
            .as_ref()
            .map(|history| message_ids(&history.messages))
            .unwrap_or_default();
        let mut pending = VecDeque::new();
        if let Some(history) = history {
            let active_run_id = active_run_id(&target).await?;
            pending.push_back(encode(&json!({
                "type":"thread-history",
                "runId":"",
                "from":"AGENT",
                "payload":{
                    "messages":history.messages,
                    "hasMore":history.has_more,
                    "activeRunId":active_run_id,
                }
            })));
        }
        Ok(Self {
            target,
            boundary,
            live_only,
            history_ids,
            runs: Vec::new(),
            run_cursor: None,
            runs_exhausted: false,
            next_run: 0,
            pending,
        })
    }

    pub(super) async fn next_chunk(&mut self) -> Result<String, sqlx::Error> {
        let deadline = Instant::now() + HEARTBEAT;
        loop {
            if let Some(chunk) = self.pending.pop_front() {
                return Ok(chunk);
            }
            match timeout_at(deadline, self.poll_once()).await {
                Ok(Ok(Some(chunk))) => return Ok(chunk),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => return Err(error),
                Err(_) => return Ok(HEARTBEAT_FRAME.to_owned()),
            }
        }
    }

    async fn poll_once(&mut self) -> Result<Option<String>, sqlx::Error> {
        self.remove_done();
        self.discover_runs().await?;
        if self.runs.is_empty() {
            tokio::time::sleep(POLL).await;
            return Ok(None);
        }
        let index = self.next_run % self.runs.len();
        let target = &self.target;
        let history_ids = &self.history_ids;
        let run = &mut self.runs[index];
        let polled = poll_run(target, run, history_ids).await?;
        if polled.more {
            self.next_run = index;
        } else {
            self.next_run = (index + 1) % self.runs.len();
        }
        self.runs[index].done = polled.done;
        if let Some(events) = polled.events {
            self.pending.push_back(events);
        }
        if let Some(status) = polled.status {
            self.pending.push_back(status);
        }
        if let Some(chunk) = self.pending.pop_front() {
            return Ok(Some(chunk));
        }
        tokio::time::sleep(POLL).await;
        Ok(None)
    }

    fn remove_done(&mut self) {
        self.runs.retain(|run| !run.done);
        if self.runs.is_empty() {
            self.next_run = 0;
        } else {
            self.next_run %= self.runs.len();
        }
    }

    async fn discover_runs(&mut self) -> Result<(), sqlx::Error> {
        if self.runs_exhausted || self.runs.len() >= RUN_PAGE {
            return Ok(());
        }
        let limit = i64::try_from(RUN_PAGE - self.runs.len()).unwrap_or(i64::MAX);
        let after = self.run_cursor.as_ref().map(|cursor| cursor.0);
        let after_id = self.run_cursor.as_ref().map(|cursor| cursor.1.as_str());
        let rows = if self.live_only {
            sqlx::query_as::<_, (String, Value, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)>(
                r#"SELECT run_id,snapshot,COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),
                COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC')
                FROM public.scarlett_workflow_snapshot
                WHERE workflow_name=$1 AND snapshot->>'orgId'=$2 AND snapshot->>'projectId'=$3::text
                  AND snapshot->>'threadId'=$4 AND "resourceId" IS NOT DISTINCT FROM $5
                  AND snapshot->>'agentId'=$6
                  AND (snapshot->>'status'='running' OR COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC') >= $7)
                  AND ($8::timestamptz IS NULL OR (COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),run_id) > ($8,$9))
                ORDER BY COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),run_id LIMIT $10"#,
            )
            .bind(NATIVE_AGENT_STREAM)
            .bind(self.target.scope.org_id())
            .bind(self.target.scope.project_id())
            .bind(&self.target.thread_id)
            .bind(&self.target.resource_id)
            .bind(&self.target.agent_id)
            .bind(self.boundary)
            .bind(after)
            .bind(after_id)
            .bind(limit)
            .fetch_all(&self.target.pool)
            .await?
        } else {
            sqlx::query_as::<_, (String, Value, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)>(
                r#"SELECT run_id,snapshot,COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),
                COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC')
                FROM public.scarlett_workflow_snapshot
                WHERE workflow_name=$1 AND snapshot->>'orgId'=$2 AND snapshot->>'projectId'=$3::text
                  AND snapshot->>'threadId'=$4 AND "resourceId" IS NOT DISTINCT FROM $5
                  AND snapshot->>'agentId'=$6
                  AND ($7::timestamptz IS NULL OR (COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),run_id) > ($7,$8))
                ORDER BY COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),run_id LIMIT $9"#,
            )
            .bind(NATIVE_AGENT_STREAM)
            .bind(self.target.scope.org_id())
            .bind(self.target.scope.project_id())
            .bind(&self.target.thread_id)
            .bind(&self.target.resource_id)
            .bind(&self.target.agent_id)
            .bind(after)
            .bind(after_id)
            .bind(limit)
            .fetch_all(&self.target.pool)
            .await?
        };
        let row_count = rows.len();
        for (run_id, value, created, updated) in rows {
            self.run_cursor = Some((created, run_id.clone()));
            let snapshot = snapshot(&value)?;
            let stored =
                !self.live_only && snapshot.status == "success" && updated <= self.boundary;
            if stored && !self.target.with_run_status {
                continue;
            }
            let existing = self.live_only && created < self.boundary;
            let cursor = if stored || existing {
                snapshot.count.checked_sub(1)
            } else {
                None
            };
            self.runs.push(RunState {
                run_id,
                cursor,
                epoch: snapshot.epoch,
                status_epoch: snapshot.epoch,
                last_status: None,
                skip_events: stored,
                done: false,
            });
        }
        if row_count < limit as usize {
            self.runs_exhausted = true;
        }
        Ok(())
    }
}

fn snapshot(value: &Value) -> Result<Snapshot, sqlx::Error> {
    let invalid = || sqlx::Error::Protocol("Invalid agent run snapshot".to_owned());
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?
        .to_owned();
    let count = value
        .get("count")
        .and_then(Value::as_i64)
        .and_then(|count| i32::try_from(count).ok())
        .ok_or_else(invalid)?;
    let epoch = value
        .get("epoch")
        .and_then(Value::as_i64)
        .and_then(|epoch| i32::try_from(epoch).ok())
        .unwrap_or(0);
    Ok(Snapshot {
        status,
        count,
        epoch,
    })
}

async fn active_run_id(target: &Target) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT run_id FROM public.scarlett_workflow_snapshot
        WHERE workflow_name=$1 AND snapshot->>'orgId'=$2 AND snapshot->>'projectId'=$3::text
          AND snapshot->>'threadId'=$4 AND "resourceId" IS NOT DISTINCT FROM $5
          AND snapshot->>'agentId'=$6 AND snapshot->>'status'='running'
        ORDER BY COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC') DESC,run_id DESC LIMIT 1"#,
    )
    .bind(NATIVE_AGENT_STREAM)
    .bind(target.scope.org_id())
    .bind(target.scope.project_id())
    .bind(&target.thread_id)
    .bind(&target.resource_id)
    .bind(&target.agent_id)
    .fetch_optional(&target.pool)
    .await
}

async fn poll_run(
    target: &Target,
    run: &mut RunState,
    history_ids: &HashSet<String>,
) -> Result<RunPoll, sqlx::Error> {
    let row = sqlx::query_as::<_, (Value, Value)>(
        r#"SELECT snapshot,COALESCE((
            SELECT jsonb_agg(jsonb_build_object('seq',page.seq,'event',page.payload) ORDER BY page.seq)
            FROM (
                SELECT seq,payload FROM public.scarlett_workflow_run_entries
                WHERE workflow_name=$1 AND run_id=$2 AND kind='agent-event'
                  AND ($3::int IS NULL OR seq>$3) ORDER BY seq LIMIT 64
            ) page),'[]'::jsonb)
        FROM public.scarlett_workflow_snapshot
        WHERE workflow_name=$1 AND run_id=$2 AND snapshot->>'orgId'=$4
          AND snapshot->>'projectId'=$5::text AND snapshot->>'threadId'=$6
          AND "resourceId" IS NOT DISTINCT FROM $7 AND snapshot->>'agentId'=$8"#,
    )
    .bind(NATIVE_AGENT_STREAM)
    .bind(&run.run_id)
    .bind(run.cursor)
    .bind(target.scope.org_id())
    .bind(target.scope.project_id())
    .bind(&target.thread_id)
    .bind(&target.resource_id)
    .bind(&target.agent_id)
    .fetch_optional(&target.pool)
    .await?;
    let Some((value, entries)) = row else {
        return Ok(RunPoll {
            events: None,
            status: None,
            done: true,
            more: false,
        });
    };
    let snapshot = snapshot(&value)?;
    if snapshot.epoch != run.epoch {
        run.epoch = snapshot.epoch;
        run.last_status = None;
        run.status_epoch = snapshot.epoch;
    }
    let rows = entries.as_array().cloned().unwrap_or_default();
    let more = rows.len() >= EVENT_PAGE as usize;
    let mut output = String::new();
    for row in &rows {
        if let Some(seq) = row
            .get("seq")
            .and_then(Value::as_i64)
            .and_then(|seq| i32::try_from(seq).ok())
        {
            run.cursor = Some(run.cursor.map_or(seq, |cursor| cursor.max(seq)));
        }
        if run.skip_events {
            continue;
        }
        let Some(mut event) = row.get("event").cloned() else {
            continue;
        };
        if filtered(&event, history_ids) {
            continue;
        }
        if event.get("runId").and_then(Value::as_str).is_none() {
            event["runId"] = json!(run.run_id);
        }
        encode_into(&mut output, &event);
    }
    let events = (!output.is_empty()).then_some(output);
    let terminal = is_terminal(&snapshot.status);
    let status_changed = run.last_status.as_deref() != Some(snapshot.status.as_str())
        || run.status_epoch != snapshot.epoch;
    let report_status = target.with_run_status
        && status_changed
        && matches!(
            snapshot.status.as_str(),
            "success" | "failed" | "aborted" | "suspended" | "interrupted"
        );
    let status = report_status.then(|| {
        run.last_status = Some(snapshot.status.clone());
        run.status_epoch = snapshot.epoch;
        encode(&json!({
            "type":"thread-run-status",
            "runId":run.run_id,
            "from":"AGENT",
            "payload":{"status":snapshot.status},
        }))
    });
    let drained = !more && run.cursor.map_or(0, |cursor| cursor + 1) >= snapshot.count;
    let done = terminal
        && drained
        && (!target.with_run_status || run.last_status.as_deref() == Some(&snapshot.status));
    Ok(RunPoll {
        events,
        status,
        done,
        more,
    })
}

fn filtered(event: &Value, history_ids: &HashSet<String>) -> bool {
    if !matches!(
        event.get("type").and_then(Value::as_str),
        Some("data-signal" | "data-user-message")
    ) {
        return false;
    }
    event
        .pointer("/data/id")
        .and_then(Value::as_str)
        .is_some_and(|id| history_ids.contains(id))
}

fn is_terminal(status: &str) -> bool {
    matches!(status, "success" | "failed" | "aborted" | "interrupted")
}

fn encode(event: &Value) -> String {
    let mut output = String::new();
    encode_into(&mut output, event);
    output
}

fn encode_into(output: &mut String, event: &Value) {
    output.push_str("data: ");
    write_js_value(event, output);
    output.push_str("\n\n");
}
