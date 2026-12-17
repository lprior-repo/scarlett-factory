//! Keyset SQL construction and statement-timeout classification.
//!
//! Start at the indexed time range, then ensure each candidate is still its
//! trace's current root, including across owners and outside the range. Limit
//! narrow keys before projecting any payload.
use super::{MAX_TRACE_BYTES, Plan, SCOPE};
use serde_json::{Value, json};

const TO_CHAR_ISO: &str = "'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'";
const TO_CHAR_MS: &str = "'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'";
const QUERY_TIMEOUT_MESSAGE: &str = "The query exceeded its execution timeout";

pub(super) fn build_sql(plan: &Plan) -> String {
    let mut idx = 3usize;
    let mut env_conj = String::new();
    if plan.env_literal.is_some() {
        env_conj = format!(r#"      AND c."environment" = ${idx}"#);
        idx += 1;
    }
    let mut keyset = String::new();
    if plan.cursor_sort.is_some() && plan.cursor_trace.is_some() {
        let s = idx;
        let t = idx + 1;
        idx += 2;
        keyset = format!(
            r#"      AND (c."startedAt" < (${s}::timestamptz AT TIME ZONE 'UTC')
             OR (c."startedAt" = (${s}::timestamptz AT TIME ZONE 'UTC') AND c."traceId" > ${t}))"#
        );
    }
    let limit_idx = idx;
    format!(
        r#"WITH keys AS MATERIALIZED (
    SELECT c."traceId", c."spanId", c."startedAt"
    FROM public.mastra_ai_spans c
    WHERE c."parentSpanId" IS NULL AND {SCOPE}
      AND c."endedAt" IS NOT NULL
      AND c."startedAt" >= ($1::timestamptz AT TIME ZONE 'UTC')
      AND c."startedAt" < ($2::timestamptz AT TIME ZONE 'UTC')
{env_conj}
{keyset}
      AND c."spanId" = (
          SELECT root."spanId" FROM public.mastra_ai_spans root
          LEFT JOIN LATERAL (
              SELECT event.cursor_id FROM public.scarlett_span_changes event
              WHERE event.trace_id = root."traceId" AND event.span_id = root."spanId"
              ORDER BY event.cursor_id DESC LIMIT 1
          ) marker ON true
          WHERE root."traceId" = c."traceId" AND root."parentSpanId" IS NULL
          ORDER BY marker.cursor_id DESC NULLS LAST, root."spanId" LIMIT 1
      )
    ORDER BY c."startedAt" DESC, c."traceId" ASC
    LIMIT ${limit_idx}::bigint
), page AS (
    SELECT *, row_number() OVER (ORDER BY "startedAt" DESC, "traceId" ASC) AS position
    FROM keys
), wire AS MATERIALIZED (
SELECT k.position, CASE WHEN k.position = ${limit_idx}::bigint THEN NULL ELSE jsonb_build_object(
    'traceId', p."traceId",
    'rootSpanId', p."spanId",
    'name', p."name",
    'entityId', p."entityId",
    'parentSpanId', p."parentSpanId",
    'createdAt', to_char(p."startedAt", {TO_CHAR_MS}),
    'metadata', p."metadata",
    '_inputRaw', p."inputPreview",
    '_outputRaw', p."outputPreview",
    '_errorRaw', p."errorPreview",
    '_inputPayload', CASE WHEN p."inputPreview" IS NULL THEN p."input" END,
    '_outputPayload', CASE WHEN p."outputPreview" IS NULL THEN p."output" END,
    '_errorPayload', CASE WHEN p."errorPreview" IS NULL THEN p."error" END,
    'threadId', p."threadId",
    'resourceId', p."resourceId",
    'startedAt', to_char(p."startedAt", {TO_CHAR_MS}),
    'endedAt', to_char(p."endedAt", {TO_CHAR_MS}),
    'entityName', p."entityName",
    'entityType', p."entityType",
    'environment', p."environment",
    'status', CASE WHEN p."error" IS NOT NULL THEN 'error' ELSE 'success' END,
    'timeToFirstChunkMs', p."timeToFirstChunkMs",
    'timeToFirstTokenMs', p."timeToFirstTokenMs",
    'outcome', p."outcome",
    'stopReason', p."stopReason",
    'stopReasonContext', p."stopReasonContext",
    '_sortAt', to_char(p."startedAt", {TO_CHAR_ISO})
)::text END AS trace
FROM page k
LEFT JOIN public.mastra_ai_spans p ON k.position < ${limit_idx}::bigint
    AND p."traceId" = k."traceId" AND p."spanId" = k."spanId"
)
SELECT position = ${limit_idx}::bigint AS lookahead,
       CASE WHEN octet_length(trace) <= {MAX_TRACE_BYTES} THEN trace END AS trace
FROM wire ORDER BY position"#
    )
}

pub(super) fn timeout_payload() -> Value {
    json!({"code": "TRACE_QUERY_EXECUTION_TIMEOUT", "message": QUERY_TIMEOUT_MESSAGE})
}

pub(super) fn is_statement_timeout(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => {
            let code_is_57014 = db.code().is_some_and(|code| format!("{code}") == "57014");
            let message_is_timeout = db.message().to_lowercase().contains("statement timeout");
            code_is_57014 && message_is_timeout
        }
        _ => false,
    }
}
