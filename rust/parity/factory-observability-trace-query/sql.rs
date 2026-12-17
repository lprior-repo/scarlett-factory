//! Keyset SQL construction and statement-timeout classification.
//!
//! Pins the completed-root canon query: `DISTINCT ON (traceId)` over root spans
//! (parentSpanId IS NULL) ordered by latest cursor marker, scoped by SCOPE, ended
//! and time-range bounded, with an optional exact environment equality and the
//! startedAt-desc keyset fence. Wire timestamps are millisecond precision while the
//! opaque continuation carries microsecond precision via `_sortAt`.
use super::{Plan, SCOPE};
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
    let mut keyset = String::from("      WHERE TRUE");
    if plan.cursor_sort.is_some() && plan.cursor_trace.is_some() {
        let s = idx;
        let t = idx + 1;
        idx += 2;
        keyset = format!(
            r#"      WHERE ((c."startedAt" AT TIME ZONE 'UTC') < ${s}::timestamptz
             OR ((c."startedAt" AT TIME ZONE 'UTC') = ${s}::timestamptz AND c."traceId" > ${t}))"#
        );
    }
    let limit_idx = idx;
    format!(
        r#"WITH canon AS (
    SELECT DISTINCT ON (s."traceId") s.*
    FROM mastra_ai_spans s
    LEFT JOIN LATERAL (
        SELECT event.cursor_id
        FROM public.scarlett_span_changes event
        WHERE event.trace_id = s."traceId" AND event.span_id = s."spanId"
        ORDER BY event.cursor_id DESC LIMIT 1
    ) marker ON true
    WHERE s."parentSpanId" IS NULL
    ORDER BY s."traceId", marker.cursor_id DESC NULLS LAST, s."spanId"
), filtered AS (
    SELECT c.*, to_char((c."startedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_ISO}) AS "_sortAt"
    FROM canon c
    WHERE {SCOPE}
      AND c."endedAt" IS NOT NULL
      AND (c."startedAt" AT TIME ZONE 'UTC') >= $1::timestamptz
      AND (c."startedAt" AT TIME ZONE 'UTC') < $2::timestamptz
{env_conj}
), page AS (
    SELECT c.* FROM filtered c
{keyset}
    ORDER BY (c."startedAt" AT TIME ZONE 'UTC') DESC, c."traceId" ASC
    LIMIT ${limit_idx}::bigint
)
SELECT jsonb_build_object(
    'traceId', p."traceId",
    'rootSpanId', p."spanId",
    'name', p."name",
    'entityId', p."entityId",
    'parentSpanId', p."parentSpanId",
    'createdAt', to_char((p."startedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_MS}),
    'metadata', p."metadata",
    '_inputRaw', p."inputPreview",
    '_outputRaw', p."outputPreview",
    '_errorRaw', p."errorPreview",
    '_inputPayload', CASE WHEN p."inputPreview" IS NULL THEN p."input" END,
    '_outputPayload', CASE WHEN p."outputPreview" IS NULL THEN p."output" END,
    '_errorPayload', CASE WHEN p."errorPreview" IS NULL THEN p."error" END,
    'threadId', p."threadId",
    'resourceId', p."resourceId",
    'startedAt', to_char((p."startedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_MS}),
    'endedAt', CASE WHEN p."endedAt" IS NULL THEN NULL ELSE to_char((p."endedAt" AT TIME ZONE 'UTC') AT TIME ZONE 'UTC', {TO_CHAR_MS}) END,
    'entityName', p."entityName",
    'entityType', p."entityType",
    'environment', p."environment",
    'status', CASE WHEN p."error" IS NOT NULL THEN 'error' ELSE 'success' END,
    'timeToFirstChunkMs', p."timeToFirstChunkMs",
    'timeToFirstTokenMs', p."timeToFirstTokenMs",
    'outcome', p."outcome",
    'stopReason', p."stopReason",
    'stopReasonContext', p."stopReasonContext",
    '_sortAt', p."_sortAt"
) AS trace
FROM page p
ORDER BY p."startedAt" DESC, p."traceId" ASC"#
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
