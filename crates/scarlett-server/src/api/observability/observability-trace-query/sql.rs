//! Keyset SQL construction and statement-timeout classification.
//!
//! Start at the indexed time range, then ensure each candidate is still its
//! trace's current root, including across owners and outside the range. Limit
//! narrow keys before projecting any payload.
use super::super::observability_scope::ObservabilityScope;
use super::super::observability_traces::completed_current_roots_where;
use super::offset::{OffsetPlan, SortDirection, SortField};
use super::{MAX_TRACE_BYTES, Plan, Planned, RootSource};
use serde_json::{Value, json};

const TO_CHAR_ISO: &str = "'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'";
const TO_CHAR_MS: &str = "'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'";
const QUERY_TIMEOUT_MESSAGE: &str = "The query exceeded its execution timeout";

/// Column resolution pinned from pg index.js compileScalarPredicate: status is
/// derived from error presence, model and provider fall back from columns to
/// string-typed attributes keys.
fn field_expr(field: &str, alias: &str) -> String {
    match field {
        "status" => {
            format!("CASE WHEN {alias}.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END")
        }
        "model" => format!(
            "COALESCE({alias}.\"model\", CASE WHEN jsonb_typeof({alias}.\"attributes\" -> 'model') = 'string' THEN {alias}.\"attributes\" ->> 'model' END)"
        ),
        "provider" => format!(
            "COALESCE({alias}.\"provider\", CASE WHEN jsonb_typeof({alias}.\"attributes\" -> 'provider') = 'string' THEN {alias}.\"attributes\" ->> 'provider' END)"
        ),
        _ => format!("{alias}.\"{field}\""),
    }
}

fn bind_value(value: &Value, idx: &mut usize, binds: &mut Vec<Value>) -> String {
    let placeholder = format!("${idx}");
    binds.push(value.clone());
    *idx += 1;
    placeholder
}

fn compare_sql(
    expr: &str,
    operator: &str,
    value: &Value,
    idx: &mut usize,
    binds: &mut Vec<Value>,
) -> String {
    let placeholder = bind_value(value, idx, binds);
    let op_sql = match operator {
        "ne" => "<>",
        "lt" => "<",
        "lte" => "<=",
        "gt" => ">",
        "gte" => ">=",
        _ => "=",
    };
    if operator == "ne" {
        format!("({expr} IS NULL OR {expr} {op_sql} {placeholder})")
    } else {
        format!("({expr} IS NOT NULL AND {expr} {op_sql} {placeholder})")
    }
}

fn membership_sql(
    expr: &str,
    operator: &str,
    values: &[Value],
    idx: &mut usize,
    binds: &mut Vec<Value>,
) -> String {
    let placeholders = values
        .iter()
        .map(|value| bind_value(value, idx, binds))
        .collect::<Vec<_>>()
        .join(", ");
    if operator == "notIn" {
        format!("({expr} IS NULL OR {expr} NOT IN ({placeholders}))")
    } else {
        format!("({expr} IS NOT NULL AND {expr} IN ({placeholders}))")
    }
}

pub(crate) fn compile_root(
    planned: &Planned,
    alias: &str,
    idx: &mut usize,
    binds: &mut Vec<Value>,
    scope: &ObservabilityScope,
) -> String {
    match planned {
        Planned::Comparison {
            field,
            operator,
            value,
        } => {
            let expr = field_expr(field, alias);
            compare_sql(&expr, operator, value, idx, binds)
        }
        Planned::Relation {
            collection: _,
            quantifier,
            predicate,
        } => {
            let child = compile_root(predicate, "s", idx, binds, scope);
            let related = scope.span_predicate("s.");
            let exists = format!(
                "EXISTS (SELECT 1 FROM public.scarlett_ai_spans s WHERE s.\"traceId\" = {alias}.\"traceId\" AND {related} AND ({child}))"
            );
            if quantifier == "none" {
                format!("NOT {exists}")
            } else {
                exists
            }
        }
        Planned::Boolean { operator, args } => {
            let joiner = if operator == "and" { " AND " } else { " OR " };
            args.iter()
                .map(|arg| format!("({})", compile_root(arg, alias, idx, binds, scope)))
                .collect::<Vec<_>>()
                .join(joiner)
        }
        Planned::Not(inner) => format!("NOT ({})", compile_root(inner, alias, idx, binds, scope)),
        Planned::Presence { field, operator } => {
            let expr = field_expr(field, alias);
            if operator == "exists" {
                format!("{expr} IS NOT NULL")
            } else {
                format!("{expr} IS NULL")
            }
        }
        Planned::Membership {
            field,
            operator,
            values,
        } => {
            let expr = field_expr(field, alias);
            membership_sql(&expr, operator, values, idx, binds)
        }
        Planned::Text {
            field,
            operator,
            value,
        } => {
            let expr = field_expr(field, alias);
            let placeholder = bind_value(value, idx, binds);
            if operator == "notIncludes" {
                format!("({expr}::text NOT ILIKE '%' || {placeholder} || '%')")
            } else {
                format!("({expr}::text ILIKE '%' || {placeholder} || '%')")
            }
        }
    }
}

pub(super) fn build_sql(plan: &Plan, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let mut binds: Vec<Value> = Vec::new();
    let mut idx = 3usize;
    let mut where_conj = String::new();
    if let Some(planned) = &plan.planned {
        let compiled = compile_root(planned, "c", &mut idx, &mut binds, scope);
        if !compiled.is_empty() {
            where_conj = format!("      AND ({compiled})");
        }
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
    let roots = root_selection(plan.root_source, scope);
    let projection = root_projection(plan.root_source, scope);
    let projection_scope = scope.span_predicate("p.");
    let sql = format!(
        r#"WITH keys AS MATERIALIZED (
    SELECT c."traceId", c."spanId", c."startedAt"
    FROM public.scarlett_ai_spans c
    WHERE {roots}
{where_conj}
{keyset}
    ORDER BY c."startedAt" DESC, c."traceId" ASC
    LIMIT ${limit_idx}::bigint
), page AS (
    SELECT *, row_number() OVER (ORDER BY "startedAt" DESC, "traceId" ASC) AS position
    FROM keys
), wire AS MATERIALIZED (
SELECT k.position, CASE WHEN k.position = ${limit_idx}::bigint THEN NULL ELSE {projection} END AS trace
FROM page k
LEFT JOIN public.scarlett_ai_spans p ON k.position < ${limit_idx}::bigint
    AND p."traceId" = k."traceId" AND p."spanId" = k."spanId" AND {projection_scope}
)
SELECT position = ${limit_idx}::bigint AS lookahead,
       CASE WHEN octet_length(trace) <= {MAX_TRACE_BYTES} THEN trace END AS trace
FROM wire ORDER BY position"#
    );
    (sql, binds)
}

pub(super) fn root_selection(source: RootSource, scope: &ObservabilityScope) -> String {
    if source == RootSource::Legacy {
        return completed_current_roots_where(scope);
    }
    let owner = scope.span_predicate("c.");
    let candidates = scope.span_predicate("r.");
    let parent = scope.span_predicate("parent.");
    format!(
        r#"{owner}
      AND c."endedAt" IS NOT NULL
      AND c."startedAt" >= ($1::timestamptz AT TIME ZONE 'UTC')
      AND c."startedAt" < ($2::timestamptz AT TIME ZONE 'UTC')
      AND c."spanId" = (
          SELECT r."spanId" FROM public.scarlett_ai_spans r
          WHERE r."traceId" = c."traceId" AND {candidates} AND NOT r."isEvent"
            AND (r."parentSpanId" IS NULL OR NOT EXISTS (
                SELECT 1 FROM public.scarlett_ai_spans parent
                WHERE parent."traceId" = r."traceId"
                  AND parent."spanId" = r."parentSpanId" AND {parent}
            ))
          ORDER BY (r."parentSpanId" IS NOT NULL OR r."externalParentSpanId" IS NOT NULL),
                   r."startedAt", r."spanId"
          LIMIT 1
      )"#
    )
}

fn root_projection(source: RootSource, scope: &ObservabilityScope) -> String {
    if source == RootSource::Legacy {
        return wire_projection();
    }
    let projection = wire_object();
    let related = scope.span_predicate("s.");
    format!(
        r#"({projection} || jsonb_build_object(
        'rootKind', CASE WHEN p."parentSpanId" IS NULL AND p."externalParentSpanId" IS NULL
                         THEN 'native' ELSE 'external' END,
        'runtimeDurationMs', GREATEST(0, EXTRACT(EPOCH FROM p."endedAt" - p."startedAt") * 1000),
        'errorCount', COALESCE(p."errorCount"::bigint, (
            SELECT count(*) FROM public.scarlett_ai_spans s
            WHERE s."traceId" = p."traceId" AND {related} AND s."error" IS NOT NULL
        ))
    ))::text"#
    )
}

pub(super) fn wire_projection() -> String {
    format!("{}::text", wire_object())
}

fn wire_object() -> String {
    format!(
        r#"jsonb_build_object(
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
)"#
    )
}

pub(super) fn build_offset_sql(
    plan: &Plan,
    offset: &OffsetPlan,
    scope: &ObservabilityScope,
) -> (String, String, Vec<Value>, usize, usize) {
    let mut binds: Vec<Value> = Vec::new();
    let mut idx = 3usize;
    let mut where_conj = String::new();
    if let Some(planned) = &plan.planned {
        let compiled = compile_root(planned, "c", &mut idx, &mut binds, scope);
        if !compiled.is_empty() {
            where_conj = format!("      AND ({compiled})");
        }
    }
    let per_page_idx = idx;
    let offset_idx = idx + 1;
    let sort_col = match offset.sort_field {
        SortField::StartedAt => "\"startedAt\"",
        SortField::EndedAt => "\"endedAt\"",
    };
    let direction = match offset.sort_direction {
        SortDirection::Asc => "ASC",
        SortDirection::Desc => "DESC",
    };
    let roots = root_selection(plan.root_source, scope);
    let projection_scope = scope.span_predicate("p.");
    let selection = format!("FROM public.scarlett_ai_spans c WHERE {roots}\n{where_conj}");
    let order = format!(r#"{sort_col} {direction} NULLS LAST, "traceId" ASC"#);
    let projection = root_projection(plan.root_source, scope);
    let count_sql = format!("SELECT COUNT(*)::bigint AS total {selection}");
    let data_sql = format!(
        r#"WITH keys AS MATERIALIZED (
    SELECT c."traceId", c."spanId", c."startedAt", c."endedAt"
    {selection}
    ORDER BY {order}
    LIMIT ${per_page_idx}::bigint OFFSET ${offset_idx}::bigint
), page AS (
    SELECT "traceId", "spanId", row_number() OVER (ORDER BY {order}) AS position FROM keys
), wire AS MATERIALIZED (
    SELECT k.position, {projection} AS trace
    FROM page k
    JOIN public.scarlett_ai_spans p ON p."traceId" = k."traceId" AND p."spanId" = k."spanId" AND {projection_scope}
)
SELECT CASE WHEN octet_length(trace) <= {MAX_TRACE_BYTES} THEN trace END AS trace
FROM wire ORDER BY position"#
    );
    (count_sql, data_sql, binds, per_page_idx, offset_idx)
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
