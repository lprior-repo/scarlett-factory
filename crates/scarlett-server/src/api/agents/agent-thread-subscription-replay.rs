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
const HELD_EVENTS: usize = 256;
const HEARTBEAT_FRAME: &str = ": heartbeat\n\n";

pub(super) struct Subscription {
    target: Target,
    boundary: chrono::DateTime<chrono::Utc>,
    boundary_ms: i64,
    live_only: bool,
    history_ids: HashSet<String>,
    runs: Vec<RunState>,
    run_cursor: Option<(chrono::DateTime<chrono::Utc>, String)>,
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
    history: HistoryFilter,
}

pub(super) struct HistoryFilter {
    held: Vec<Value>,
    matched: bool,
}

impl Default for HistoryFilter {
    fn default() -> Self {
        Self {
            held: Vec::new(),
            matched: false,
        }
    }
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
            boundary_ms: boundary.timestamp_millis(),
            boundary,
            live_only,
            history_ids,
            runs: Vec::new(),
            run_cursor: None,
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
        let boundary_ms = self.boundary_ms;
        let filter_history = !self.live_only;
        let run = &mut self.runs[index];
        let polled = poll_run(target, run, history_ids, boundary_ms, filter_history).await?;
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
        if self.runs.len() < RUN_PAGE {
            self.discover_cursor_runs().await?;
        }
        self.discover_active_runs().await
    }

    async fn discover_cursor_runs(&mut self) -> Result<(), sqlx::Error> {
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
            .bind(self.target.scope.project_id().to_string())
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
            .bind(self.target.scope.project_id().to_string())
            .bind(&self.target.thread_id)
            .bind(&self.target.resource_id)
            .bind(&self.target.agent_id)
            .bind(after)
            .bind(after_id)
            .bind(limit)
            .fetch_all(&self.target.pool)
            .await?
        };
        for (run_id, value, created, updated) in rows {
            self.run_cursor = Some((created, run_id.clone()));
            if self.runs.iter().any(|run| run.run_id == run_id) {
                continue;
            }
            self.add_run(run_id, &value, created, updated)?;
        }
        Ok(())
    }

    async fn discover_active_runs(&mut self) -> Result<(), sqlx::Error> {
        let limit = i64::try_from(RUN_PAGE).unwrap_or(i64::MAX);
        let rows = sqlx::query_as::<_, (String, Value, chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)>(
            r#"SELECT run_id,snapshot,COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),
            COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC')
            FROM public.scarlett_workflow_snapshot
            WHERE workflow_name=$1 AND snapshot->>'orgId'=$2 AND snapshot->>'projectId'=$3::text
              AND snapshot->>'threadId'=$4 AND "resourceId" IS NOT DISTINCT FROM $5
              AND snapshot->>'agentId'=$6
              AND snapshot->>'status' IN ('running','suspended')
            ORDER BY COALESCE("updatedAtZ","updatedAt" AT TIME ZONE 'UTC') DESC,run_id DESC LIMIT $7"#,
        )
        .bind(NATIVE_AGENT_STREAM)
        .bind(self.target.scope.org_id())
        .bind(self.target.scope.project_id().to_string())
        .bind(&self.target.thread_id)
        .bind(&self.target.resource_id)
        .bind(&self.target.agent_id)
        .bind(limit)
        .fetch_all(&self.target.pool)
        .await?;
        for (run_id, value, created, updated) in rows {
            if self.runs.iter().any(|run| run.run_id == run_id) {
                continue;
            }
            self.add_run(run_id, &value, created, updated)?;
        }
        Ok(())
    }

    fn add_run(
        &mut self,
        run_id: String,
        value: &Value,
        created: chrono::DateTime<chrono::Utc>,
        updated: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), sqlx::Error> {
        let snapshot = snapshot(value)?;
        let stored = !self.live_only && snapshot.status == "success" && updated <= self.boundary;
        if stored && !self.target.with_run_status {
            return Ok(());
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
            history: HistoryFilter::default(),
        });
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
    .bind(target.scope.project_id().to_string())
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
    boundary_ms: i64,
    filter_history: bool,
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
    .bind(target.scope.project_id().to_string())
    .bind(&target.thread_id)
    .bind(&target.resource_id)
    .bind(&target.agent_id)
    .fetch_optional(&target.pool)
    .await?;
    let Some((value, entries)) = row else {
        let mut output = String::new();
        run.history.settle(&mut output);
        return Ok(RunPoll {
            events: (!output.is_empty()).then_some(output),
            status: None,
            done: true,
            more: false,
        });
    };
    let pending = pending_approvals(&value);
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
        let stamp = take_stamp(&mut event);
        if event.get("runId").and_then(Value::as_str).is_none() {
            event["runId"] = json!(run.run_id);
        }
        if skip_approval(&event, &pending) {
            continue;
        }
        if filter_history {
            run.history.push(
                event,
                stamp,
                boundary_ms,
                &target.thread_id,
                history_ids,
                &mut output,
            );
        } else {
            encode_into(&mut output, &event);
        }
    }
    let terminal = is_terminal(&snapshot.status);
    let drained = !more && run.cursor.map_or(0, |cursor| cursor + 1) >= snapshot.count;
    if filter_history && snapshot.status != "running" {
        run.history.settle(&mut output);
    }
    let events = (!output.is_empty()).then_some(output);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Disposition {
    Send,
    Hold,
    Skip,
    Discard,
}

impl HistoryFilter {
    pub(super) fn push(
        &mut self,
        event: Value,
        stamp: Option<i64>,
        boundary_ms: i64,
        thread_id: &str,
        history_ids: &HashSet<String>,
        output: &mut String,
    ) {
        match disposition(&event, stamp, boundary_ms, thread_id, history_ids) {
            Disposition::Skip => {}
            Disposition::Discard => {
                self.held.clear();
                self.matched = true;
            }
            Disposition::Send => {
                self.flush(output);
                encode_into(output, &event);
            }
            Disposition::Hold => {
                if self.matched {
                    encode_into(output, &event);
                } else {
                    if self.held.len() >= HELD_EVENTS {
                        self.flush(output);
                    }
                    self.held.push(event);
                }
            }
        }
    }

    pub(super) fn settle(&mut self, output: &mut String) {
        self.flush(output);
    }

    fn flush(&mut self, output: &mut String) {
        for event in self.held.drain(..) {
            encode_into(output, &event);
        }
    }
}

fn disposition(
    event: &Value,
    stamp: Option<i64>,
    boundary_ms: i64,
    thread_id: &str,
    history_ids: &HashSet<String>,
) -> Disposition {
    if filtered(event, history_ids) {
        return Disposition::Skip;
    }
    if event.get("transient").and_then(Value::as_bool) == Some(true)
        || matches!(
            event.get("type").and_then(Value::as_str),
            Some("tool-call-approval" | "tool-call-suspended" | "error" | "abort")
        )
    {
        return Disposition::Send;
    }
    if event.get("type").and_then(Value::as_str) == Some("finish")
        && saved_in_history(event, thread_id, history_ids)
    {
        return Disposition::Discard;
    }
    let Some(stamp) = stamp else {
        return Disposition::Send;
    };
    if stamp >= boundary_ms || event.get("type").and_then(Value::as_str) == Some("finish") {
        Disposition::Send
    } else {
        Disposition::Hold
    }
}

fn saved_in_history(event: &Value, thread_id: &str, history_ids: &HashSet<String>) -> bool {
    let Some(messages) = event
        .pointer("/payload/response/uiMessages")
        .and_then(Value::as_array)
    else {
        return false;
    };
    !messages.is_empty()
        && messages.iter().all(|message| {
            message
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| history_ids.contains(id))
                && message
                    .pointer("/metadata/threadId")
                    .and_then(Value::as_str)
                    == Some(thread_id)
        })
}

pub(super) fn pending_approvals(snapshot: &Value) -> HashSet<String> {
    let mut pending = HashSet::new();
    if snapshot.get("status").and_then(Value::as_str) == Some("resuming") {
        if let Some(call) = snapshot.get("rollbackCall") {
            insert_call_id(&mut pending, call);
        }
    }
    if let Some(calls) = snapshot.get("calls").and_then(Value::as_array) {
        for call in calls {
            if call.get("requiresApproval").and_then(Value::as_bool) == Some(true)
                && call.get("approved").is_none_or(Value::is_null)
            {
                insert_call_id(&mut pending, call);
            }
        }
    }
    pending
}

fn insert_call_id(pending: &mut HashSet<String>, call: &Value) {
    if let Some(id) = call.get("toolCallId").and_then(Value::as_str) {
        pending.insert(id.to_owned());
    }
}

pub(super) fn skip_approval(event: &Value, pending: &HashSet<String>) -> bool {
    approval_event(event) && !approval_pending(event, pending)
}

fn approval_event(event: &Value) -> bool {
    match event.get("type").and_then(Value::as_str) {
        Some("tool-call-approval" | "tool-call-suspended") => true,
        Some("tool-call") => {
            event
                .pointer("/payload/requiresApproval")
                .and_then(Value::as_bool)
                == Some(true)
        }
        _ => false,
    }
}

fn approval_pending(event: &Value, pending: &HashSet<String>) -> bool {
    event
        .pointer("/payload/toolCallId")
        .and_then(Value::as_str)
        .is_some_and(|id| pending.contains(id))
}

pub(super) fn take_stamp(event: &mut Value) -> Option<i64> {
    event.as_object_mut()?.shift_remove("journaledAt")?.as_i64()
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
