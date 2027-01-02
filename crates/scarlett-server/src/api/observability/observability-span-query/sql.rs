use super::super::observability_scope::ObservabilityScope;
use super::SpanQueryRequest;
use super::cursor::Cursor;
use super::planner::{Planned, PlannedValue};
use regex::Regex;
use sqlx::Row;
use sqlx::postgres::PgRow;
use std::sync::LazyLock;

pub(super) const SPAN_TABLE: &str = "public.scarlett_ai_spans";
const EVENT_TABLE: &str = "public.scarlett_observability_events";

pub(super) const IDENTITIES: [&str; 4] = ["organizationId", "resourceId", "traceId", "spanId"];

const READINESS_COLUMNS: [&str; 46] = [
    "organizationId",
    "resourceId",
    "traceId",
    "spanId",
    "parentSpanId",
    "name",
    "spanType",
    "entityType",
    "entityId",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "rootEntityVersionId",
    "threadId",
    "runId",
    "sessionId",
    "userId",
    "requestId",
    "serviceName",
    "experimentId",
    "environment",
    "source",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
    "outcome",
    "stopReason",
    "model",
    "provider",
    "error",
    "startedAt",
    "endedAt",
    "startedAtZ",
    "endedAtZ",
    "stopReasonContext",
    "inputPreview",
    "outputPreview",
    "errorPreview",
    "input",
    "output",
    "attributes",
];

#[derive(Debug)]
pub(in crate::units) enum Param {
    Text(String),
    Double(f64),
}

pub(super) struct Sql {
    pub text: String,
    pub params: Vec<Param>,
}

impl Sql {
    fn new() -> Self {
        Self {
            text: String::new(),
            params: Vec::new(),
        }
    }

    fn ph(&mut self, param: Param) -> String {
        self.params.push(param);
        format!("${}", self.params.len())
    }

    fn push_str(&mut self, part: &str) {
        self.text.push_str(part);
    }
}

fn pg_word_ranges() -> &'static str {
    static RANGES: LazyLock<String> = LazyLock::new(|| {
        let Ok(re) = Regex::new(r"[\p{L}\p{M}\p{N}\p{Cn}]+") else {
            return String::new();
        };
        let mut text = String::with_capacity(1_114_112 * 4);
        for cp in 0u32..=1_114_111 {
            if (0xD800..=0xDFFF).contains(&cp) {
                continue;
            }
            if let Some(ch) = char::from_u32(cp) {
                text.push(ch);
            }
        }
        let mut out = String::new();
        for m in re.find_iter(&text) {
            let matched = m.as_str();
            let first = matched.chars().next();
            let last = matched.chars().last();
            if let (Some(f), Some(l)) = (first, last) {
                push_escaped_cp(&mut out, f as u32);
                if f != l {
                    out.push('-');
                    push_escaped_cp(&mut out, l as u32);
                }
            }
        }
        out
    });
    RANGES.as_str()
}

fn push_escaped_cp(out: &mut String, cp: u32) {
    if cp > 0xFFFF {
        out.push_str(&format!("\\U{:08x}", cp));
    } else {
        out.push_str(&format!("\\u{:04x}", cp));
    }
}

pub(in crate::units) fn compile_predicate(
    planned: &Planned,
    prefix: &str,
    params: &mut Vec<Param>,
    counter: &mut usize,
    scope: &ObservabilityScope,
) -> String {
    let col = |field: &str| {
        if prefix != "event_rel" {
            return format!("{prefix}.\"{field}\"");
        }
        let value = format!("{prefix}.payload->>'{field}'");
        match field {
            "startedAt" | "endedAt" => format!("CASE WHEN pg_input_is_valid({value}, 'timestamp with time zone') THEN ({value})::timestamptz END"),
            "durationMs" | "timeToFirstChunkMs" | "timeToFirstTokenMs" => format!("CASE WHEN pg_input_is_valid({value}, 'double precision') THEN ({value})::float8 END"),
            _ => format!("({value})"),
        }
    };
    let next_ph = |params: &mut Vec<Param>, counter: &mut usize, param: Param| -> String {
        params.push(param);
        *counter += 1;
        format!("${}", *counter)
    };
    match planned {
        Planned::Comparison {
            field,
            operator,
            value,
        } => {
            let col = col(field);
            let (cast, param) = value.to_sql();
            let ph = next_ph(params, counter, param);
            let ph = format!("{ph}{cast}");
            match operator.as_str() {
                "eq" => format!("{col} IS NOT NULL AND {col} = {ph}"),
                "ne" => format!("{col} IS NULL OR {col} <> {ph}"),
                "lt" => format!("{col} IS NOT NULL AND {col} < {ph}"),
                "lte" => format!("{col} IS NOT NULL AND {col} <= {ph}"),
                "gt" => format!("{col} IS NOT NULL AND {col} > {ph}"),
                _ => format!("{col} IS NOT NULL AND {col} >= {ph}"),
            }
        }
        Planned::Membership {
            field,
            operator,
            values,
        } => {
            let col = col(field);
            let mut placeholders = Vec::new();
            for value in values {
                let (cast, param) = value.to_sql();
                let ph = next_ph(params, counter, param);
                placeholders.push(format!("{ph}{cast}"));
            }
            let list = placeholders.join(", ");
            match operator.as_str() {
                "in" => format!("{col} IS NOT NULL AND {col} IN ({list})"),
                _ => format!("{col} IS NULL OR {col} NOT IN ({list})"),
            }
        }
        Planned::Presence { field, operator } => {
            let col = col(field);
            if operator == "exists" {
                format!("{col} IS NOT NULL")
            } else {
                format!("{col} IS NULL")
            }
        }
        Planned::Collection {
            field,
            operator,
            value,
        } => {
            let col = col(field);
            let ph = next_ph(params, counter, Param::Text(value.clone()));
            let term = format!("strpos(lower({col}), lower({ph})) > 0");
            if operator == "notIncludes" {
                format!("NOT ({term})")
            } else {
                term
            }
        }
        Planned::Text {
            field,
            operator,
            value,
        } => {
            let col = col(field);
            let ph = next_ph(params, counter, Param::Text(format!(" {value} ")));
            let found = format!(
                "strpos(' ' || replace(lower(regexp_replace({col}, '[^{ranges}]+', ' ', 'g')), 'ς', 'σ') || ' ', {ph}) > 0",
                ranges = pg_word_ranges()
            );
            if operator == "notMatches" {
                format!("COALESCE(NOT ({found}), false)")
            } else {
                format!("COALESCE({found}, false)")
            }
        }
        Planned::Boolean { operator, args } => {
            let joiner = if operator == "and" { " AND " } else { " OR " };
            args.iter()
                .map(|arg| {
                    format!(
                        "({})",
                        compile_predicate(arg, prefix, params, counter, scope)
                    )
                })
                .collect::<Vec<_>>()
                .join(joiner)
        }
        Planned::Not(arg) => {
            format!(
                "NOT ({})",
                compile_predicate(arg, prefix, params, counter, scope)
            )
        }
        Planned::Relation {
            collection,
            quantifier,
            predicate,
        } => {
            let exists = if collection == "spans" {
                let nested = compile_predicate(predicate, "rel", params, counter, scope);
                let related_scope = scope.span_predicate("rel.");
                format!("EXISTS (SELECT 1 FROM (SELECT *, \"source\" AS \"executionSource\" FROM {SPAN_TABLE}) rel WHERE rel.\"traceId\" = {prefix}.\"traceId\" AND {related_scope} AND rel.\"endedAt\" IS NOT NULL AND ({nested}))")
            } else {
                let nested = compile_predicate(predicate, "event_rel", params, counter, scope);
                let related_scope = scope.event_predicate("event_rel.");
                let kind = if collection == "scores" { "score" } else { "feedback" };
                format!("EXISTS (SELECT 1 FROM {EVENT_TABLE} event_rel WHERE event_rel.kind = '{kind}' AND event_rel.payload->>'traceId' = {prefix}.\"traceId\" AND {related_scope} AND ({nested}))")
            };
            if quantifier == "none" {
                format!("NOT {exists}")
            } else {
                exists
            }
        }
    }
}

pub(super) async fn span_query_ready(pool: &sqlx::PgPool) -> bool {
    let row = sqlx::query(
        "SELECT coalesce(array_agg(a.attname::text) FILTER (WHERE a.attname IS NOT NULL), ARRAY[]::text[]) AS fields
         FROM pg_attribute a
         WHERE a.attrelid = to_regclass('public.scarlett_ai_spans')
           AND a.attnum > 0 AND NOT a.attisdropped
           AND has_column_privilege(a.attrelid, a.attnum, 'SELECT')",
    )
    .fetch_one(pool)
    .await;
    let row = match row {
        Ok(row) => row,
        Err(_) => return false,
    };
    let fields: Vec<String> = row.try_get::<Vec<String>, _>("fields").unwrap_or_default();
    READINESS_COLUMNS
        .iter()
        .all(|column| fields.iter().any(|field| field == column))
}

fn param_for_sort(field: &str, value: &PlannedValue) -> Param {
    match field {
        "startedAt" | "endedAt" => match value {
            PlannedValue::Timestamp(text) => Param::Text(text.clone()),
            other => planned_param(other),
        },
        _ => planned_param(value),
    }
}

fn planned_param(value: &PlannedValue) -> Param {
    match value {
        PlannedValue::Text(text) => Param::Text(text.clone()),
        PlannedValue::Number(number) => Param::Double(*number),
        PlannedValue::Timestamp(text) => Param::Text(text.clone()),
    }
}

fn sort_cast(field: &str) -> &'static str {
    match field {
        "startedAt" | "endedAt" => "::timestamptz",
        "durationMs" | "timeToFirstChunkMs" | "timeToFirstTokenMs" => "::float8",
        _ => "::text",
    }
}

pub(super) fn build_span_query(
    request: &SpanQueryRequest,
    scope: &ObservabilityScope,
    cursor: Option<&Cursor>,
    planned: Option<&Planned>,
) -> Sql {
    let org = scope.organization_id();
    let user_id = scope.user_id();
    let mut sql = Sql::new();
    sql.push_str("WITH candidate_ids AS MATERIALIZED (
    SELECT DISTINCT \"organizationId\", \"resourceId\", \"traceId\", \"spanId\" FROM public.scarlett_ai_spans
    WHERE \"startedAtZ\" >= ");
    let from_ph = sql.ph(Param::Text(super::planner::to_iso_exact(request.from_dt)));
    sql.push_str(&format!("{from_ph}::timestamptz AND \"startedAtZ\" < "));
    let to_ph = sql.ph(Param::Text(super::planner::to_iso_exact(request.to_dt)));
    sql.push_str(&format!("{to_ph}::timestamptz AND \"endedAt\" IS NOT NULL AND \"endedAtZ\" >= {from_ph}::timestamptz
      AND \"organizationId\" = "));
    let org_ph = sql.ph(Param::Text(org.to_owned()));
    sql.push_str(&format!("{org_ph} AND \"userId\" = "));
    let user_ph = sql.ph(Param::Text(user_id.to_owned()));
    let span_scope = scope.span_predicate("");
    sql.push_str(&format!("{user_ph} AND {span_scope}
  ), current_spans AS MATERIALIZED (
    SELECT DISTINCT ON (\"organizationId\", \"resourceId\", \"traceId\", \"spanId\")
      \"organizationId\", \"resourceId\", \"traceId\", \"spanId\", \"parentSpanId\", name, \"spanType\",
      \"entityType\", \"entityId\", \"entityName\", \"entityVersionId\", \"parentEntityType\", \"parentEntityId\",
      \"parentEntityName\", \"parentEntityVersionId\", \"rootEntityType\", \"rootEntityId\", \"rootEntityName\",
      \"rootEntityVersionId\", \"threadId\", \"runId\", \"sessionId\", \"userId\", \"requestId\", \"serviceName\",
      \"experimentId\", environment, \"source\" AS \"executionSource\", \"timeToFirstChunkMs\", \"timeToFirstTokenMs\",
      outcome, \"stopReason\", model, provider, error,
      \"inputPreview\", \"outputPreview\", \"errorPreview\",
      \"spanId\"::text AS version,
      \"startedAtZ\" AS \"startedAt\",
      \"endedAtZ\" AS \"endedAt\",
      (EXTRACT(EPOCH FROM (\"endedAtZ\" - \"startedAtZ\")) * 1000)::float8 AS \"durationMs\",
      CASE WHEN error IS NULL THEN 'success' ELSE 'error' END AS status
    FROM public.scarlett_ai_spans
    WHERE \"endedAt\" IS NOT NULL AND \"endedAtZ\" >= {from_ph}::timestamptz
      AND (\"organizationId\" IS NULL, COALESCE(\"organizationId\", ''), \"resourceId\" IS NULL,
           COALESCE(\"resourceId\", ''), \"traceId\", \"spanId\") IN (
         SELECT \"organizationId\" IS NULL, COALESCE(\"organizationId\", ''), \"resourceId\" IS NULL,
               COALESCE(\"resourceId\", ''), \"traceId\", \"spanId\" FROM candidate_ids)
      AND \"organizationId\" = {org_ph} AND \"userId\" = {user_ph} AND {span_scope}
    ORDER BY \"organizationId\", \"resourceId\", \"traceId\", \"spanId\", \"endedAtZ\" DESC, \"spanId\" DESC
  ), selected AS (
    SELECT * FROM current_spans s WHERE s.\"startedAt\" >= {from_ph}::timestamptz AND s.\"startedAt\" < {to_ph}::timestamptz"));

    let mut counter = sql.params.len();
    let predicate_sql = match planned {
        Some(planned) => compile_predicate(planned, "s", &mut sql.params, &mut counter, scope),
        None => "TRUE".to_owned(),
    };
    sql.push_str(&format!(" AND ({predicate_sql})\n  )"));

    let sort_col = if request.order_field == "model" || request.order_field == "provider" {
        format!("s.\"{}\" COLLATE \"C\"", request.order_field)
    } else {
        format!("s.\"{}\"", request.order_field)
    };
    let direction = if request.order_direction == "asc" {
        "ASC"
    } else {
        "DESC"
    };

    let mut terms: Vec<String> = Vec::new();
    let mut equal_parts: Vec<String> = Vec::new();
    if let Some(cursor) = cursor {
        match &cursor.sort_value {
            None => equal_parts.push(format!("{sort_col} IS NULL")),
            Some(sort_value) => {
                let param = param_for_sort(&request.order_field, sort_value);
                let ph = sql.ph(param);
                let ph = format!("{ph}{}", sort_cast(&request.order_field));
                let op = if request.order_direction == "asc" {
                    ">"
                } else {
                    "<"
                };
                terms.push(format!("{sort_col} {op} {ph}"));
                terms.push(format!("{sort_col} IS NULL"));
                equal_parts.push(format!("{sort_col} = {ph}"));
            }
        }
        for key in IDENTITIES {
            let value: Option<String> = match key {
                "organizationId" => Some(org.to_owned()),
                "resourceId" => cursor.resource_id.clone(),
                "traceId" => Some(cursor.trace_id.clone()),
                _ => Some(cursor.span_id.clone()),
            };
            let ref_col = format!("s.\"{key}\" COLLATE \"C\"");
            match value {
                None => equal_parts.push(format!("{ref_col} IS NULL")),
                Some(value) => {
                    let ph = sql.ph(Param::Text(value));
                    let phc = format!("{ph} COLLATE \"C\"");
                    let equal_join = equal_parts.join(" AND ");
                    let cond = if equal_parts.is_empty() {
                        format!("({ref_col} > {phc} OR {ref_col} IS NULL)")
                    } else {
                        format!("(({equal_join}) AND ({ref_col} > {phc} OR {ref_col} IS NULL))")
                    };
                    terms.push(cond);
                    equal_parts.push(format!("{ref_col} = {phc}"));
                }
            }
        }
    }
    let after_sql = if terms.is_empty() {
        "TRUE".to_owned()
    } else {
        format!("({})", terms.join(" OR "))
    };

    let identity_order = IDENTITIES
        .iter()
        .map(|key| format!("\"{key}\" COLLATE \"C\" ASC NULLS LAST"))
        .collect::<Vec<_>>()
        .join(", ");
    let limit_ph = sql.ph(Param::Double(request.limit + 1.0));

    sql.push_str(&format!(
        "
  SELECT s.\"organizationId\", s.\"resourceId\", s.\"traceId\", s.\"spanId\", s.\"parentSpanId\", s.name,
    s.\"spanType\", s.\"entityType\", s.\"entityId\", s.\"entityName\", s.\"entityVersionId\",
    s.\"parentEntityType\", s.\"parentEntityId\", s.\"parentEntityName\", s.\"parentEntityVersionId\",
    s.\"rootEntityType\", s.\"rootEntityId\", s.\"rootEntityName\", s.\"rootEntityVersionId\",
    s.\"threadId\", s.\"runId\", s.\"sessionId\", s.\"userId\", s.\"requestId\", s.\"serviceName\",
    s.\"experimentId\", s.environment, s.\"executionSource\", s.\"timeToFirstChunkMs\", s.\"timeToFirstTokenMs\",
    s.outcome, s.\"stopReason\", s.model, s.provider,
    s.\"inputPreview\", s.\"outputPreview\", s.\"errorPreview\",
    s.\"startedAt\", s.\"endedAt\", s.\"durationMs\", s.status, s.version
  FROM selected s WHERE {after_sql}
  ORDER BY {sort_col} {direction} NULLS LAST, {identity_order}
  LIMIT {limit_ph}::bigint"
    ));
    sql
}

pub(super) enum HydrateError {
    Row(sqlx::Error),
}

pub(super) async fn hydrate_payloads(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_rows: &[PgRow],
    scope: &ObservabilityScope,
) -> Result<Vec<PgRow>, HydrateError> {
    if page_rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = String::from(
        "SELECT \"organizationId\", \"resourceId\", \"traceId\", \"spanId\",
      \"stopReasonContext\"::text AS \"stopReasonContext\",
      COALESCE(\"model\", CASE WHEN jsonb_typeof(\"attributes\" -> 'model') = 'string' THEN \"attributes\" ->> 'model' END) AS model,
      COALESCE(\"provider\", CASE WHEN jsonb_typeof(\"attributes\" -> 'provider') = 'string' THEN \"attributes\" ->> 'provider' END) AS provider,
      \"inputPreview\", \"input\"::text AS \"inputPayload\",
      \"outputPreview\", \"output\"::text AS \"outputPayload\",
      \"errorPreview\", \"error\"::text AS \"errorPayload\"
    FROM public.scarlett_ai_spans
    WHERE ",
    );
    let span_scope = scope.span_predicate("");
    sql.push_str(&span_scope);
    sql.push_str(" AND (");
    let mut params: Vec<Param> = Vec::new();
    let mut clauses = Vec::new();
    for row in page_rows {
        let organization_id: Option<String> =
            row.try_get("organizationId").map_err(HydrateError::Row)?;
        let resource_id: Option<String> = row.try_get("resourceId").map_err(HydrateError::Row)?;
        let trace_id: String = row.try_get("traceId").map_err(HydrateError::Row)?;
        let span_id: String = row.try_get("spanId").map_err(HydrateError::Row)?;
        let mut clause = String::from("(");
        match organization_id {
            Some(text) => {
                params.push(Param::Text(text));
                clause.push_str(&format!(
                    "\"organizationId\" IS NOT DISTINCT FROM ${}::text AND ",
                    params.len()
                ));
            }
            None => clause.push_str("\"organizationId\" IS NULL AND "),
        }
        match resource_id {
            Some(text) => {
                params.push(Param::Text(text));
                clause.push_str(&format!(
                    "\"resourceId\" IS NOT DISTINCT FROM ${}::text AND ",
                    params.len()
                ));
            }
            None => clause.push_str("\"resourceId\" IS NULL AND "),
        }
        params.push(Param::Text(trace_id));
        clause.push_str(&format!("\"traceId\" = ${} AND ", params.len()));
        params.push(Param::Text(span_id));
        clause.push_str(&format!("\"spanId\" = ${}", params.len()));
        clause.push(')');
        clauses.push(clause);
    }
    sql.push_str(&clauses.join(" OR "));
    sql.push(')');

    let mut query = sqlx::query(&sql);
    for param in params {
        query = match param {
            Param::Text(text) => query.bind(text),
            Param::Double(number) => query.bind(number),
        };
    }
    query.fetch_all(&mut **tx).await.map_err(HydrateError::Row)
}
