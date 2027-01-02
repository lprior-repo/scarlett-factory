use std::time::{Duration, SystemTime};

use chrono::NaiveDateTime;
use opentelemetry::{InstrumentationScope, KeyValue, trace::{SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState}};
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use scarlett_scrub::Redactor;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::{sync::{mpsc, oneshot}, task::JoinHandle, time::{interval, timeout, MissedTickBehavior}};

#[path = "trace-destination.rs"]
mod destination;
#[path = "trace-export-cursor.rs"]
mod cursor;

const BATCH: usize = 64;
const PAGE_LIMIT: i64 = 64;
const QUEUE: usize = 256;
const SEND_TIMEOUT: Duration = Duration::from_secs(1);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(250);

pub(crate) struct TraceExport {
    stop: oneshot::Sender<()>,
    reader: JoinHandle<()>,
    sender: JoinHandle<()>,
}

pub(crate) async fn start(pool: &PgPool, offline: bool) -> Option<TraceExport> {
    if offline || !super::enabled() { return None; }
    let destination = match destination::destination(crate::launch_environment::operator_var) {
        Ok(value) => value?,
        Err(()) => {
            tracing::warn!("Invalid trace destination; export disabled");
            return None;
        }
    };
    match timeout(SEND_TIMEOUT, TraceExport::launch(pool.clone(), destination)).await {
        Ok(Ok(worker)) => Some(worker),
        _ => {
            tracing::warn!("Trace feed unavailable; export disabled");
            None
        }
    }
}

impl TraceExport {
    async fn launch(pool: PgPool, destination: destination::Destination) -> sqlx::Result<Self> {
        let key = identity(&destination.endpoint);
        let (start, position) = cursor::load(&pool, &key).await?;
        let (stop, shutdown) = oneshot::channel();
        let (queue, receiver) = mpsc::channel(QUEUE);
        let reader = tokio::spawn(forward(pool.clone(), start, position, destination.content, destination.fields, queue, shutdown));
        let sender = tokio::spawn(deliver(destination.exporter, receiver, pool, key));
        Ok(Self { stop, reader, sender })
    }

    pub(crate) async fn shutdown(mut self) {
        let _ = self.stop.send(());
        if !matches!(timeout(Duration::from_secs(1), &mut self.reader).await, Ok(Ok(()))) {
            self.reader.abort();
            tracing::warn!("Trace feed did not finish draining");
        }
        if !matches!(timeout(DRAIN_TIMEOUT, &mut self.sender).await, Ok(Ok(()))) {
            self.sender.abort();
            tracing::warn!("Trace collector did not finish draining");
        }
    }
}

struct Delivery {
    span: Option<SpanData>,
    transaction: String,
    cursor: i64,
}

async fn deliver(exporter: impl SpanExporter, mut receiver: mpsc::Receiver<Delivery>, pool: PgPool, key: String) {
    loop {
        let mut batch = Vec::with_capacity(BATCH);
        if receiver.recv_many(&mut batch, BATCH).await == 0 { break; }
        let until = tokio::time::Instant::now() + Duration::from_millis(50);
        while batch.len() < BATCH {
            let remaining = BATCH - batch.len();
            match tokio::time::timeout_at(until, receiver.recv_many(&mut batch, remaining)).await {
                Ok(0) | Err(_) => break,
                Ok(_) => (),
            }
        }
        let Some((transaction, position)) = batch.last().map(|last| (last.transaction.clone(), last.cursor)) else { continue; };
        let spans: Vec<SpanData> = batch.into_iter().filter_map(|delivery| delivery.span).collect();
        let mut reported = false;
        while !spans.is_empty() {
            if matches!(timeout(SEND_TIMEOUT, exporter.export(spans.clone())).await, Ok(Ok(()))) {
                break;
            }
            if !reported {
                tracing::warn!(count = spans.len(), "Collector unavailable; retrying trace batch");
                reported = true;
            }
            tokio::time::sleep(POLL).await;
        }
        let mut reported = false;
        while cursor::save(&pool, &key, &transaction, position).await.is_err() {
            if !reported {
                tracing::warn!("Trace export cursor save failed; retrying");
                reported = true;
            }
            tokio::time::sleep(POLL).await;
        }
    }
    if exporter.force_flush().is_err() { tracing::warn!("Trace flush failed"); }
    if exporter.shutdown_with_timeout(SEND_TIMEOUT).is_err() { tracing::warn!("Trace exporter shutdown failed"); }
}

const PAGE: &str = r#"WITH changes AS MATERIALIZED (
    SELECT xact_id, cursor_id, trace_id, span_id, organization_id, project_id
    FROM public.scarlett_branch_changes
    WHERE (xact_id, cursor_id) > ($1::text::xid8, $2::bigint)
      AND ($4 OR xact_id < pg_snapshot_xmin(pg_current_snapshot()))
    ORDER BY xact_id, cursor_id LIMIT $5
)
SELECT c.xact_id::text AS transaction_id, c.cursor_id,
       left(s."traceId",256) AS trace_id, left(s."spanId",256) AS span_id,
       left(COALESCE(s."parentSpanId",s."externalParentSpanId"),256) AS parent_id,
       s."spanType" AS kind, s."startedAt" AS started, s."endedAt" AS ended,
       (s.error IS NOT NULL AND s.error <> 'null'::jsonb OR s.outcome IN ('error','failed','interrupted')) IS TRUE AS failed,
       CASE WHEN $3 AND octet_length(s.input::text) <= 4096 THEN s.input::text END AS input,
       CASE WHEN $3 AND octet_length(s.output::text) <= 4096 THEN s.output::text END AS output,
       s.project_id, left(s."runId",256) AS run_id, left(s."sessionId",256) AS session_id,
       CASE WHEN s.provider IN ('openai','anthropic','azure','google','bedrock','ollama','mistral')
         THEN s.provider END AS provider,
       CASE WHEN $3 AND octet_length(s.model) <= 128 THEN s.model END AS model
FROM changes c LEFT JOIN public.scarlett_ai_spans s
  ON s."traceId" = c.trace_id AND s."spanId" = c.span_id
 AND s.project_id = c.project_id AND COALESCE(s."organizationId", 'local') = c.organization_id
 AND NOT s."isEvent" AND s."endedAt" >= s."startedAt"
 AND s."spanType" IN ('agent_run','model_generation','model_step','model_inference','model_chunk',
 'tool_call','mcp_tool_call','provider_tool_call','client_tool_call','workflow_run','workflow_step',
 'workflow_conditional','workflow_conditional_eval','workflow_parallel','workflow_loop',
 'workflow_sleep','workflow_wait_event','workflow_workflow')
 AND NOT EXISTS (SELECT 1 FROM public.scarlett_branch_changes newer
    WHERE newer.trace_id=c.trace_id AND newer.span_id=c.span_id
      AND newer.organization_id=c.organization_id AND newer.project_id=c.project_id
      AND (newer.xact_id,newer.cursor_id)>(c.xact_id,c.cursor_id))
ORDER BY c.xact_id, c.cursor_id"#;

#[derive(sqlx::FromRow)]
struct Record {
    transaction_id: String,
    cursor_id: i64,
    trace_id: Option<String>,
    span_id: Option<String>,
    parent_id: Option<String>,
    kind: Option<String>,
    started: Option<NaiveDateTime>,
    ended: Option<NaiveDateTime>,
    failed: bool,
    input: Option<String>,
    output: Option<String>,
    project_id: Option<uuid::Uuid>,
    run_id: Option<String>,
    session_id: Option<String>,
    provider: Option<String>,
    model: Option<String>,
}

async fn forward(pool: PgPool, mut xid: String, mut cursor: i64, content: Option<Redactor>, fields: Vec<String>,
    queue: mpsc::Sender<Delivery>, mut shutdown: oneshot::Receiver<()>) {
    let mut ticks = interval(POLL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut draining = false;
    let mut unavailable = false;
    loop {
        if !draining {
            tokio::select! {
                biased;
                _ = &mut shutdown => draining = true,
                _ = ticks.tick() => (),
            }
        }
        let query = sqlx::query_as::<_, Record>(PAGE).bind(&xid).bind(cursor)
            .bind(content.is_some()).bind(draining).bind(PAGE_LIMIT).fetch_all(&pool);
        let Ok(Ok(page)) = timeout(Duration::from_millis(500), query).await else {
            if !unavailable { tracing::warn!("Trace change feed unavailable"); }
            if draining { break; }
            unavailable = true;
            continue;
        };
        unavailable = false;
        let full = i64::try_from(page.len()) == Ok(PAGE_LIMIT);
        for mut row in page {
            let next_xid = std::mem::take(&mut row.transaction_id);
            let next_cursor = row.cursor_id;
            let delivery = Delivery { span: row.convert(content.as_ref(), &fields), transaction: next_xid.clone(), cursor: next_cursor };
            if queue.send(delivery).await.is_err() { return; }
            xid = next_xid;
            cursor = next_cursor;
        }
        if draining && !full { break; }
        if full { ticks.reset_immediately(); }
    }
}

fn identity(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

fn span_id(value: &str) -> Option<SpanId> {
    if value.len() == 16 && let Ok(id) = SpanId::from_hex(value) && id != SpanId::INVALID {
        return Some(id);
    }
    SpanId::from_hex(identity(value).get(..16)?).ok()
}

fn trace_id(value: &str) -> Option<TraceId> {
    if value.len() == 32 && let Ok(id) = TraceId::from_hex(value) && id != TraceId::INVALID {
        return Some(id);
    }
    TraceId::from_hex(identity(value).get(..32)?).ok()
}

fn mask_fields(value: &mut serde_json::Value, fields: &[String]) {
    match value {
        serde_json::Value::Object(object) => {
            for (key, value) in object {
                if fields.iter().any(|field| key.eq_ignore_ascii_case(field)) {
                    *value = serde_json::Value::String(scarlett_scrub::MARKER.to_owned());
                } else {
                    mask_fields(value, fields);
                }
            }
        }
        serde_json::Value::Array(array) => {
            for value in array { mask_fields(value, fields); }
        }
        _ => (),
    }
}

impl Record {
    fn convert(self, content: Option<&Redactor>, fields: &[String]) -> Option<SpanData> {
        let kind = self.kind?;
        let (operation, semantic, span_kind) = match kind.as_str() {
            "agent_run" => ("invoke_agent", "AGENT", SpanKind::Internal),
            "workflow_run" => ("invoke_workflow", "CHAIN", SpanKind::Internal),
            v if v.starts_with("workflow_") => ("workflow_step", "CHAIN", SpanKind::Internal),
            v if v.starts_with("model_") => ("chat", "LLM", SpanKind::Client),
            _ => ("execute_tool", "TOOL", SpanKind::Internal),
        };
        let mut attributes = vec![KeyValue::new("scarlett.span.type", kind.clone()),
            KeyValue::new("gen_ai.operation.name", operation), KeyValue::new("openinference.span.kind", semantic)];
        if let Some(project) = self.project_id { attributes.push(KeyValue::new("scarlett.project.id", project.to_string())); }
        for (key, value) in [("scarlett.run.id", self.run_id), ("session.id", self.session_id)] {
            if let Some(value) = value { attributes.push(KeyValue::new(key, identity(&value))); }
        }
        if let Some(provider) = self.provider {
            attributes.push(KeyValue::new("gen_ai.provider.name", provider));
        }
        if let Some(redactor) = content {
            if let Some(model) = self.model && redactor.text(&model).is_none() {
                attributes.push(KeyValue::new("gen_ai.request.model", model));
            }
            for (key, value) in [("input.value", self.input), ("output.value", self.output)] {
                let Some(value) = value else { continue; };
                if value.len() > 65536 { continue; }
                let value = if fields.is_empty() {
                    value
                } else {
                    let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(&value) else { continue; };
                    mask_fields(&mut parsed, fields);
                    parsed.to_string()
                };
                let clean = match redactor.bytes(value.as_bytes()) {
                    None => value,
                    Some(bytes) => String::from_utf8(bytes.to_vec()).ok()?,
                };
                if clean.len() <= 4096 { attributes.push(KeyValue::new(key, clean)); }
            }
        }
        let started: SystemTime = self.started?.and_utc().into();
        let ended: SystemTime = self.ended?.and_utc().into();
        if started < SystemTime::UNIX_EPOCH || ended < started { return None; }
        Some(SpanData {
            span_context: SpanContext::new(trace_id(&self.trace_id?)?, span_id(&self.span_id?)?,
                TraceFlags::SAMPLED, false, TraceState::default()),
            parent_span_id: match self.parent_id { Some(id) => span_id(&id)?, None => SpanId::INVALID },
            parent_span_is_remote: false, span_kind, name: kind.into(), start_time: started, end_time: ended,
            attributes, dropped_attributes_count: 0, events: Default::default(), links: Default::default(),
            status: if self.failed { Status::error("operation failed") } else { Status::Ok },
            instrumentation_scope: InstrumentationScope::builder("scarlett").build(),
        })
    }
}

#[cfg(test)]
#[path = "trace-export-tests.rs"]
mod tests;
