use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, SecondsFormat};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgPool};

const BODY_ISSUE: &str = "The value does not match the thread-query request contract";
const MAX_ROWS: u64 = 100;
const MAX_OLDER: u64 = 1000;
const MAX_CURSOR: usize = 8192;
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;

#[cfg(test)]
#[path = "factory-observability-thread-query-tests.rs"]
mod tests;

const THREAD_FIELDS: [&str; 23] = [
    "threadId",
    "organizationId",
    "firstTraceId",
    "lastTraceId",
    "resourceId",
    "userId",
    "entityType",
    "entityId",
    "entityName",
    "entityVersionId",
    "runId",
    "sessionId",
    "requestId",
    "serviceName",
    "experimentId",
    "environment",
    "executionSource",
    "status",
    "startedAt",
    "endedAt",
    "traceCount",
    "timeToFirstChunkMs",
    "timeToFirstTokenMs",
];
use super::observability_scope::ObservabilityScope;
use super::observability_traces::{completed_current_roots_where, completed_roots};

#[derive(Debug)]
enum ThreadPredicate {
    Boolean {
        operator: String,
        args: Vec<ThreadPredicate>,
    },
    Not(Box<ThreadPredicate>),
    Traces {
        quantifier: String,
        predicate: super::observability_trace_query::Planned,
    },
}

#[derive(Debug)]
enum RowPredicate {
    Compare {
        field: String,
        operator: String,
        value: Value,
    },
    Membership {
        field: String,
        operator: String,
        values: Vec<Value>,
    },
    Presence {
        field: String,
        operator: String,
    },
    Boolean {
        operator: String,
        args: Vec<RowPredicate>,
    },
    Not(Box<RowPredicate>),
}

struct RequestPage {
    limit: u64,
    after: Option<String>,
}

struct Cursor {
    thread_id: String,
    organization_id: Option<String>,
    sort_value: String,
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    local: bool,
    scope: &ObservabilityScope,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, String> {
    if !local {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": super::factory_scarlett_api_observability::DOMAIN_UNAVAILABLE}),
        )));
    }
    let Some(Value::Object(root)) = body.as_ref() else {
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            validation_error(
                "The thread query is invalid",
                vec![
                    json!({"code":"invalid_request","path":[],"message":if body.is_none() {"Invalid input: expected object, received undefined"} else {"Invalid input: expected object"}}),
                ],
            ),
        ));
    };
    if root.contains_key("timeRange") {
        query_rows(pool, root, scope).await
    } else {
        query_older(pool, root, scope).await
    }
}

async fn query_rows(
    pool: &PgPool,
    root: &Map<String, Value>,
    scope: &ObservabilityScope,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, String> {
    let plan = match parse_rows(root, scope) {
        Ok(plan) => plan,
        Err(issues) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                query_error("The thread query is invalid", issues),
            ));
        }
    };
    let (rows, _permit) = match execute_thread_page(pool, || build_rows_sql(&plan, scope)).await? {
        ThreadPage::Rows(rows, permit) => (rows, permit),
        ThreadPage::Rejected(response, busy) => {
            return Ok(if busy {
                super::observability_analytics::AdmissionReply::Busy(response)
            } else {
                super::observability_analytics::AdmissionReply::Complete(response)
            });
        }
    };
    let has_more = rows.len() > plan.page.limit as usize;
    let mut page_rows = rows
        .into_iter()
        .take(plan.page.limit as usize)
        .collect::<Vec<_>>();
    for row in &mut page_rows {
        if let Some(object) = row.as_object_mut() {
            for (field, raw, payload) in [
                ("inputPreview", "_inputRaw", "_inputPayload"),
                ("outputPreview", "_outputRaw", "_outputPayload"),
                ("errorPreview", "_errorRaw", "_errorPayload"),
            ] {
                let raw_value = object.remove(raw);
                let payload_value = object.remove(payload).unwrap_or(Value::Null);
                object.insert(
                    field.to_owned(),
                    super::observability_trace_query::preview::read_preview(
                        raw_value.as_ref(),
                        &payload_value,
                    ),
                );
            }
        }
    }
    let next = if has_more {
        page_rows
            .last()
            .and_then(|row| cursor_for_row(row, &plan.binding, &plan.order_field))
    } else {
        None
    };
    Ok(super::observability_analytics::AdmissionReply::Complete((
        StatusCode::OK,
        json!({"threads":page_rows,"page":{"next":next}}),
    )))
}

async fn query_older(
    pool: &PgPool,
    root: &Map<String, Value>,
    scope: &ObservabilityScope,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, String> {
    let plan = match parse_older(root, scope) {
        Ok(plan) => plan,
        Err(issues) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                query_error("The trace query is invalid", issues),
            ));
        }
    };
    let (rows, _permit) = match execute_thread_page(pool, || build_older_sql(&plan, scope)).await? {
        ThreadPage::Rows(rows, permit) => (rows, permit),
        ThreadPage::Rejected(response, busy) => {
            return Ok(if busy {
                super::observability_analytics::AdmissionReply::Busy(response)
            } else {
                super::observability_analytics::AdmissionReply::Complete(response)
            });
        }
    };
    let has_more = rows.len() > plan.page.limit as usize;
    let page_rows = rows
        .into_iter()
        .take(plan.page.limit as usize)
        .collect::<Vec<_>>();
    let next = if has_more {
        page_rows
            .last()
            .and_then(|row| row.get("threadId").and_then(Value::as_str))
            .and_then(|thread_id| encode_older_cursor(&plan.binding, thread_id))
    } else {
        None
    };
    Ok(super::observability_analytics::AdmissionReply::Complete((
        StatusCode::OK,
        json!({"threads":page_rows,"page":{"next":next}}),
    )))
}

enum ThreadPage {
    Rows(Vec<Value>, tokio::sync::SemaphorePermit<'static>),
    Rejected((StatusCode, Value), bool),
}

async fn execute_thread_page(
    pool: &PgPool,
    build: impl FnOnce() -> (String, Vec<Value>),
) -> Result<ThreadPage, String> {
    let Ok((permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(ThreadPage::Rejected(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limits"}),
            ),
            true,
        ));
    };
    let (sql, binds) = build();
    match tokio::time::timeout_at(deadline, fetch_page(pool, &sql, &binds)).await {
        Err(_) => Ok(ThreadPage::Rejected(
            (
                StatusCode::GATEWAY_TIMEOUT,
                json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded the database execution timeout"}),
            ),
            false,
        )),
        Ok(Err(error)) => Err(error),
        Ok(Ok(rows)) => Ok(ThreadPage::Rows(rows, permit)),
    }
}

struct RowsPlan {
    range_mode: String,
    range_field: String,
    from: String,
    to: String,
    order_field: String,
    order_direction: String,
    page: RequestPage,
    predicate: Option<RowPredicate>,
    cursor: Option<Cursor>,
    binding: String,
}

struct OlderPlan {
    from: String,
    to: String,
    trace_predicate: Option<super::observability_trace_query::Planned>,
    thread_predicate: Option<ThreadPredicate>,
    page: RequestPage,
    cursor: Option<String>,
    binding: String,
}

#[path = "factory-observability-thread-query-plan.rs"]
mod plan;
use plan::{parse_older, parse_rows};

fn build_rows_sql(plan: &RowsPlan, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let mut binds = vec![json!(plan.from), json!(plan.to)];
    let mut idx = 3;
    let mut where_clause = if plan.range_mode == "traces" {
        "q.\"inWindow\"".to_owned()
    } else {
        let range_column = row_expr(&plan.range_field, "q");
        format!(
            "{range_column} >= ($1::timestamptz AT TIME ZONE 'UTC') AND {range_column} < ($2::timestamptz AT TIME ZONE 'UTC')"
        )
    };
    if let Some(predicate) = &plan.predicate {
        where_clause.push_str(&format!(
            " AND ({})",
            compile_row_predicate(predicate, "q", &mut idx, &mut binds)
        ));
    }
    let (cursor_sql, cursor_binds) = rows_cursor_clause(plan, &mut idx);
    binds.extend(cursor_binds);
    let limit_index = idx;
    binds.push(json!(plan.page.limit + 1));
    let direction = if plan.order_direction == "asc" {
        "ASC"
    } else {
        "DESC"
    };
    let sort = if plan.order_field == "startedAt" {
        "rowStartedAt"
    } else {
        "rowEndedAt"
    };
    let roots = completed_roots(scope);
    let sql = format!(
        r#"WITH scoped_roots AS (
        SELECT c.* FROM public.scarlett_ai_spans c WHERE {roots} AND c."threadId" IS NOT NULL
    ), ranked AS (
        SELECT r.*,
          min(r."startedAt") OVER population AS "rowStartedAt",
          max(r."endedAt") OVER population AS "rowEndedAt",
          count(*) OVER population AS "rowTraceCount",
          first_value(r."traceId") OVER first_order AS "firstTraceId",
          first_value(r."traceId") OVER last_order AS "lastTraceId",
          first_value(r."resourceId") OVER first_order AS "rowResourceId",
          first_value(r."userId") OVER first_order AS "rowUserId",
          first_value(r."entityType") OVER first_order AS "rowEntityType",
          first_value(r."entityId") OVER first_order AS "rowEntityId",
          first_value(r."entityName") OVER first_order AS "rowEntityName",
          first_value(r."entityVersionId") OVER first_order AS "rowEntityVersionId",
          first_value(r."runId") OVER first_order AS "rowRunId",
          first_value(r."sessionId") OVER first_order AS "rowSessionId",
          first_value(r."requestId") OVER first_order AS "rowRequestId",
          first_value(r."serviceName") OVER first_order AS "rowServiceName",
          first_value(r."experimentId") OVER first_order AS "rowExperimentId",
          first_value(r."environment") OVER first_order AS "rowEnvironment",
          first_value(r.source) OVER first_order AS "rowExecutionSource",
          first_value(CASE WHEN r."spanType" = 'agent_run' THEN r."timeToFirstChunkMs" END) OVER first_order AS "rowTimeToFirstChunkMs",
          first_value(CASE WHEN r."spanType" = 'agent_run' THEN r."timeToFirstTokenMs" END) OVER first_order AS "rowTimeToFirstTokenMs",
          first_value(r."inputPreview") OVER first_order AS "rowInputPreview",
          first_value(r.input) OVER first_order AS "rowInput",
          first_value(r."outputPreview") OVER last_order AS "rowOutputPreview",
          first_value(r.output) OVER last_order AS "rowOutput",
          first_value(r."errorPreview") OVER last_order AS "rowErrorPreview",
          first_value(r.error) OVER last_order AS "rowError",
          first_value(CASE WHEN r."error" IS NULL THEN 'success' ELSE 'error' END) OVER last_order AS "rowStatus",
          bool_or(r."startedAt" >= ($1::timestamptz AT TIME ZONE 'UTC') AND r."startedAt" < ($2::timestamptz AT TIME ZONE 'UTC')) OVER population AS "inWindow",
          row_number() OVER first_order AS rank
        FROM scoped_roots r
        WINDOW population AS (PARTITION BY r."organizationId", r."threadId" ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING),
          first_order AS (PARTITION BY r."organizationId", r."threadId" ORDER BY r."startedAt",r."traceId" COLLATE "C" ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING),
          last_order AS (PARTITION BY r."organizationId", r."threadId" ORDER BY r."startedAt" DESC,r."traceId" COLLATE "C" DESC ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)
    ), thread_rows AS (SELECT * FROM ranked WHERE rank=1),
    filtered AS (SELECT q.* FROM thread_rows q WHERE {where_clause}{cursor_sql}
        ORDER BY q."{sort}" {direction} NULLS LAST, q."organizationId" COLLATE "C" ASC NULLS LAST, q."threadId" COLLATE "C" ASC LIMIT ${limit_index}::double precision::bigint)
    SELECT jsonb_build_object(
      'organizationId',f."organizationId",'threadId',f."threadId",'firstTraceId',f."firstTraceId",'lastTraceId',f."lastTraceId",
      'resourceId',f."rowResourceId",'userId',f."rowUserId",'entityType',f."rowEntityType",'entityId',f."rowEntityId",'entityName',f."rowEntityName",
      'entityVersionId',f."rowEntityVersionId",'runId',f."rowRunId",'sessionId',f."rowSessionId",'requestId',f."rowRequestId",'serviceName',f."rowServiceName",
      'experimentId',f."rowExperimentId",'environment',f."rowEnvironment",'executionSource',f."rowExecutionSource",'status',f."rowStatus",
      'startedAt',to_char(f."rowStartedAt" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
      'endedAt',to_char(f."rowEndedAt" AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
      'timeToFirstChunkMs',f."rowTimeToFirstChunkMs",'timeToFirstTokenMs',f."rowTimeToFirstTokenMs",
      '_inputRaw',f."rowInputPreview",'_inputPayload',f."rowInput",'_outputRaw',f."rowOutputPreview",'_outputPayload',f."rowOutput",
      '_errorRaw',f."rowErrorPreview",'_errorPayload',f."rowError",'traceCount',f."rowTraceCount")
    FROM filtered f ORDER BY f."{sort}" {direction} NULLS LAST, f."organizationId" COLLATE "C" ASC NULLS LAST, f."threadId" COLLATE "C" ASC"#
    );
    (sql, binds)
}

fn rows_cursor_clause(plan: &RowsPlan, idx: &mut usize) -> (String, Vec<Value>) {
    let Some(cursor) = &plan.cursor else {
        return (String::new(), Vec::new());
    };
    let time_idx = *idx;
    *idx += 1;
    let mut binds = vec![json!(cursor.sort_value)];
    let key_after = if let Some(organization_id) = &cursor.organization_id {
        let organization_idx = *idx;
        *idx += 1;
        binds.push(json!(organization_id));
        let thread_idx = *idx;
        *idx += 1;
        binds.push(json!(cursor.thread_id));
        format!(
            "(q.\"organizationId\" IS NULL OR q.\"organizationId\" COLLATE \"C\" > ${organization_idx} OR (q.\"organizationId\" = ${organization_idx} AND q.\"threadId\" COLLATE \"C\" > ${thread_idx}))"
        )
    } else {
        let thread_idx = *idx;
        *idx += 1;
        binds.push(json!(cursor.thread_id));
        format!("(q.\"organizationId\" IS NULL AND q.\"threadId\" COLLATE \"C\" > ${thread_idx})")
    };
    let time_cmp = if plan.order_direction == "asc" {
        ">"
    } else {
        "<"
    };
    let sort_column = row_expr(&plan.order_field, "q");
    let clause = format!(
        " AND ({sort_column} {time_cmp} (${time_idx}::text::timestamptz AT TIME ZONE 'UTC') OR ({sort_column} = (${time_idx}::text::timestamptz AT TIME ZONE 'UTC') AND {key_after}))"
    );
    (clause, binds)
}

fn build_older_sql(plan: &OlderPlan, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let mut binds = vec![json!(plan.from), json!(plan.to)];
    let mut idx = 3;
    let trace_filter = plan
        .trace_predicate
        .as_ref()
        .map(|p| {
            super::observability_trace_query::compile_root(p, "c", &mut idx, &mut binds, scope)
        })
        .unwrap_or_else(|| "TRUE".to_owned());
    let thread_filter = plan
        .thread_predicate
        .as_ref()
        .map(|p| compile_thread_predicate(p, "t", &mut idx, &mut binds, scope))
        .unwrap_or_else(|| "TRUE".to_owned());
    let (cursor_sql, cursor_binds) = older_cursor_clause(plan, &mut idx);
    binds.extend(cursor_binds);
    let limit_index = idx;
    binds.push(json!(plan.page.limit + 1));
    let roots = completed_current_roots_where(scope);
    let sql = format!(
        r#"WITH eligible_roots AS MATERIALIZED (
      SELECT c.* FROM public.scarlett_ai_spans c
      WHERE {roots}
        AND c."threadId" IS NOT NULL AND ({trace_filter})
    ), thread_ids AS (
      SELECT t."threadId" COLLATE "C" AS "threadId" FROM eligible_roots t GROUP BY t."threadId" COLLATE "C"
    ), qualified AS (
      SELECT t."threadId" FROM thread_ids t WHERE ({thread_filter})
    )
    SELECT jsonb_build_object('threadId',q."threadId") FROM qualified q
    WHERE true {cursor_sql} ORDER BY q."threadId" COLLATE "C" ASC LIMIT ${limit_index}::double precision::bigint"#
    );
    (sql, binds)
}

fn compile_thread_predicate(
    predicate: &ThreadPredicate,
    alias: &str,
    idx: &mut usize,
    binds: &mut Vec<Value>,
    scope: &ObservabilityScope,
) -> String {
    match predicate {
        ThreadPredicate::Boolean { operator, args } => {
            let joiner = if operator == "and" { " AND " } else { " OR " };
            args.iter()
                .map(|arg| {
                    format!(
                        "({})",
                        compile_thread_predicate(arg, alias, idx, binds, scope)
                    )
                })
                .collect::<Vec<_>>()
                .join(joiner)
        }
        ThreadPredicate::Not(inner) => format!(
            "NOT ({})",
            compile_thread_predicate(inner, alias, idx, binds, scope)
        ),
        ThreadPredicate::Traces {
            quantifier,
            predicate,
        } => {
            let child =
                super::observability_trace_query::compile_root(predicate, "s", idx, binds, scope);
            let exists = format!(
                "EXISTS (SELECT 1 FROM eligible_roots s WHERE s.\"threadId\" COLLATE \"C\"={alias}.\"threadId\" COLLATE \"C\" AND ({child}))"
            );
            if quantifier == "none" {
                format!("NOT {exists}")
            } else {
                exists
            }
        }
    }
}

fn compile_row_predicate(
    predicate: &RowPredicate,
    alias: &str,
    idx: &mut usize,
    binds: &mut Vec<Value>,
) -> String {
    match predicate {
        RowPredicate::Compare {
            field,
            operator,
            value,
        } => {
            let expr = row_expr(field, alias);
            let placeholder = row_value_placeholder(field, value, idx, binds);
            let cmp = match operator.as_str() {
                "ne" => "<>",
                "lt" => "<",
                "lte" => "<=",
                "gt" => ">",
                "gte" => ">=",
                _ => "=",
            };
            if operator == "ne" {
                format!("({expr} IS NULL OR {expr} {cmp} {placeholder})")
            } else {
                format!("({expr} IS NOT NULL AND {expr} {cmp} {placeholder})")
            }
        }
        RowPredicate::Membership {
            field,
            operator,
            values,
        } => {
            let expr = row_expr(field, alias);
            let placeholders = values
                .iter()
                .map(|value| row_value_placeholder(field, value, idx, binds))
                .collect::<Vec<_>>()
                .join(",");
            if operator == "notIn" {
                format!("({expr} IS NULL OR {expr} NOT IN ({placeholders}))")
            } else {
                format!("({expr} IS NOT NULL AND {expr} IN ({placeholders}))")
            }
        }
        RowPredicate::Presence { field, operator } => {
            let expr = row_expr(field, alias);
            if operator == "exists" {
                format!("{expr} IS NOT NULL")
            } else {
                format!("{expr} IS NULL")
            }
        }
        RowPredicate::Boolean { operator, args } => {
            let joiner = if operator == "and" { " AND " } else { " OR " };
            args.iter()
                .map(|arg| format!("({})", compile_row_predicate(arg, alias, idx, binds)))
                .collect::<Vec<_>>()
                .join(joiner)
        }
        RowPredicate::Not(inner) => {
            format!("NOT ({})", compile_row_predicate(inner, alias, idx, binds))
        }
    }
}

fn row_value_placeholder(
    field: &str,
    value: &Value,
    idx: &mut usize,
    binds: &mut Vec<Value>,
) -> String {
    let raw = bind(value, idx, binds);
    if matches!(field, "startedAt" | "endedAt") {
        format!("({raw}::text::timestamptz AT TIME ZONE 'UTC')")
    } else if value.is_string() {
        format!("{raw}::text")
    } else {
        format!("{raw}::double precision")
    }
}

fn row_expr(field: &str, alias: &str) -> String {
    match field {
        "organizationId" => format!("{alias}.\"organizationId\""),
        "status" => format!("{alias}.\"rowStatus\""),
        "startedAt" => format!("{alias}.\"rowStartedAt\""),
        "endedAt" => format!("{alias}.\"rowEndedAt\""),
        "traceCount" => format!("{alias}.\"rowTraceCount\""),
        "timeToFirstChunkMs" => format!("{alias}.\"rowTimeToFirstChunkMs\""),
        "timeToFirstTokenMs" => format!("{alias}.\"rowTimeToFirstTokenMs\""),
        "resourceId" | "userId" | "entityType" | "entityId" | "entityName" | "entityVersionId"
        | "runId" | "sessionId" | "requestId" | "serviceName" | "experimentId" | "environment"
        | "executionSource" => {
            let mut column = format!("{alias}.\"row{field}\"");
            let offset = alias.len() + 5;
            column[offset..offset + 1].make_ascii_uppercase();
            column
        }
        _ => format!("{alias}.\"{field}\""),
    }
}

fn older_cursor_clause(plan: &OlderPlan, idx: &mut usize) -> (String, Vec<Value>) {
    let Some(cursor) = &plan.cursor else {
        return (String::new(), Vec::new());
    };
    let placeholder = format!("${idx}::text COLLATE \"C\"");
    *idx += 1;
    (
        format!(" AND q.\"threadId\" COLLATE \"C\" > {placeholder}"),
        vec![json!(cursor)],
    )
}

fn bind(value: &Value, idx: &mut usize, binds: &mut Vec<Value>) -> String {
    let placeholder = format!("${idx}");
    *idx += 1;
    binds.push(value.clone());
    placeholder
}

async fn fetch_page(pool: &PgPool, sql: &str, binds: &[Value]) -> Result<Vec<Value>, String> {
    let mut connection = pool.acquire().await.map_err(|error| error.to_string())?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(|error| error.to_string())?;
    let outcome = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(|error| error.to_string())?;
        let mut query = sqlx::query_scalar::<_, Value>(sql);
        for value in binds {
            query = match value {
                Value::String(text) => query.bind(text),
                Value::Number(number) => query.bind(number.as_f64().unwrap_or_default()),
                Value::Bool(flag) => query.bind(*flag),
                other => query.bind(other),
            };
        }
        query
            .fetch_all(&mut *transaction)
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    match transaction.rollback().await {
        Ok(()) if outcome.is_ok() => connection.return_to_pool().await,
        Ok(()) => {}
        Err(error) => return Err(error.to_string()),
    }
    outcome
}

fn cursor_for_row(row: &Value, binding: &str, field: &str) -> Option<String> {
    let org = row.get("organizationId")?;
    let organization_id = if org.is_null() {
        None
    } else {
        Some(org.as_str()?.to_owned())
    };
    let thread_id = row.get("threadId")?.as_str()?.to_owned();
    let sort_value = row.get(field)?.as_str()?.to_owned();
    encode_rows_cursor(
        binding,
        &Cursor {
            thread_id,
            organization_id,
            sort_value,
        },
    )
}

fn encode_rows_cursor(binding: &str, cursor: &Cursor) -> Option<String> {
    let value = json!({"version":1,"result":"threadRows","binding":binding,"values":{"organizationId":cursor.organization_id,"threadId":cursor.thread_id,"sortValue":cursor.sort_value}});
    encode_value(&value)
}

fn encode_older_cursor(binding: &str, thread_id: &str) -> Option<String> {
    encode_value(
        &json!({"version":1,"binding":binding,"values":{"result":"threads","threadId":thread_id}}),
    )
}

fn decode_rows_cursor(raw: &str, binding: &str) -> Result<Cursor, bool> {
    let value = decode_value(raw).ok_or(false)?;
    if !has_exact_keys(&value, &["version", "result", "binding", "values"])
        || value.get("version").and_then(Value::as_u64) != Some(1)
        || value.get("result").and_then(Value::as_str) != Some("threadRows")
        || !value
            .get("binding")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() == 64)
    {
        return Err(false);
    }
    if value.get("binding").and_then(Value::as_str) != Some(binding) {
        return Err(true);
    }
    let values = value.get("values").ok_or(false)?;
    if !has_exact_keys(values, &["organizationId", "threadId", "sortValue"]) {
        return Err(false);
    }
    let org = values.get("organizationId").ok_or(false)?;
    let organization_id = if org.is_null() {
        None
    } else {
        Some(org.as_str().ok_or(false)?.to_owned())
    };
    let thread_id = values
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .ok_or(false)?
        .to_owned();
    let sort_value = values
        .get("sortValue")
        .and_then(Value::as_str)
        .ok_or(false)?
        .to_owned();
    if DateTime::parse_from_rfc3339(&sort_value).is_err() {
        return Err(false);
    }
    Ok(Cursor {
        thread_id,
        organization_id,
        sort_value,
    })
}

fn decode_older_cursor(raw: &str, binding: &str) -> Result<String, bool> {
    let value = decode_value(raw).ok_or(false)?;
    if !has_exact_keys(&value, &["version", "binding", "values"])
        || value.get("version").and_then(Value::as_u64) != Some(1)
        || value.pointer("/values/result").and_then(Value::as_str) != Some("threads")
        || !value
            .get("binding")
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() == 64)
    {
        return Err(false);
    }
    if value.get("binding").and_then(Value::as_str) != Some(binding) {
        return Err(true);
    }
    let values = value.get("values").ok_or(false)?;
    if !has_exact_keys(values, &["result", "threadId"]) {
        return Err(false);
    }
    values
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .map(str::to_owned)
        .ok_or(false)
}

fn has_exact_keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    })
}

fn decode_value(raw: &str) -> Option<Value> {
    if raw.len() > MAX_CURSOR
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(raw).ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn encode_value(value: &Value) -> Option<String> {
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).ok()?);
    (encoded.len() <= MAX_CURSOR).then_some(encoded)
}

fn rows_binding(
    mode: &str,
    field: &str,
    from: &str,
    to: &str,
    predicate: Option<&RowPredicate>,
    order_field: &str,
    order_direction: &str,
    scope: &ObservabilityScope,
) -> String {
    let mut material = json!({
        "version":1,"result":"threadRows","projectId":scope.project_id(),
        "timeRange":{"mode":mode,"field":field,"from":from,"to":to},
        "orderBy":{"field":order_field,"direction":order_direction},
    });
    if let (Some(predicate), Some(object)) = (predicate, material.as_object_mut()) {
        object.insert("where".to_owned(), predicate.to_value());
    }
    digest(&material)
}

fn older_binding(
    from: &str,
    to: &str,
    traces: Option<&super::observability_trace_query::Planned>,
    predicate: Option<&ThreadPredicate>,
    scope: &ObservabilityScope,
) -> String {
    let mut material = json!({
        "result":"threads","projectId":scope.project_id(),
        "traces":{"timeRange":{"from":from,"to":to}},
        "orderBy":{"field":"threadId","direction":"asc"},
    });
    if let Some(object) = material.as_object_mut() {
        if let Some(traces) = traces {
            object
                .get_mut("traces")
                .and_then(Value::as_object_mut)
                .expect("traces object is created above")
                .insert("where".to_owned(), trace_predicate_value(traces));
        }
        if let Some(predicate) = predicate {
            object.insert("where".to_owned(), thread_predicate_value(predicate));
        }
    }
    digest(&material)
}

impl RowPredicate {
    fn to_value(&self) -> Value {
        match self {
            RowPredicate::Compare {
                field,
                operator,
                value,
            } => json!({"type":"comparison","field":field,"operator":operator,"value":value}),
            RowPredicate::Membership {
                field,
                operator,
                values,
            } => json!({"type":"membership","field":field,"operator":operator,"values":values}),
            RowPredicate::Presence { field, operator } => {
                json!({"type":"presence","field":field,"operator":operator})
            }
            RowPredicate::Boolean { operator, args } => {
                json!({"type":"boolean","operator":operator,"args":args.iter().map(RowPredicate::to_value).collect::<Vec<_>>()})
            }
            RowPredicate::Not(inner) => json!({"type":"not","arg":inner.to_value()}),
        }
    }
}

fn thread_predicate_value(predicate: &ThreadPredicate) -> Value {
    match predicate {
        ThreadPredicate::Boolean { operator, args } => {
            json!({"type":"boolean","operator":operator,"args":args.iter().map(thread_predicate_value).collect::<Vec<_>>()})
        }
        ThreadPredicate::Not(inner) => json!({"type":"not","arg":thread_predicate_value(inner)}),
        ThreadPredicate::Traces {
            quantifier,
            predicate,
        } => {
            json!({"type":"relation","collection":"traces","quantifier":quantifier,"predicate":trace_predicate_value(predicate)})
        }
    }
}

fn trace_predicate_value(predicate: &super::observability_trace_query::Planned) -> Value {
    use super::observability_trace_query::Planned;
    match predicate {
        Planned::Comparison {
            field,
            operator,
            value,
        } => json!({"type":"comparison","field":field,"operator":operator,"value":value}),
        Planned::Presence { field, operator } => {
            json!({"type":"presence","field":field,"operator":operator})
        }
        Planned::Membership {
            field,
            operator,
            values,
        } => json!({"type":"membership","field":field,"operator":operator,"values":values}),
        Planned::Text {
            field,
            operator,
            value,
        } => json!({"type":"text","field":field,"operator":operator,"value":value}),
        Planned::Boolean { operator, args } => {
            json!({"type":"boolean","operator":operator,"args":args.iter().map(trace_predicate_value).collect::<Vec<_>>()})
        }
        Planned::Not(inner) => json!({"type":"not","arg":trace_predicate_value(inner)}),
        Planned::Relation {
            collection,
            quantifier,
            predicate,
        } => {
            json!({"type":"relation","collection":collection,"quantifier":quantifier,"predicate":trace_predicate_value(predicate)})
        }
    }
}

fn digest(value: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(stable_stringify(value).as_bytes());
    format!("{:x}", hasher.finalize())
}

fn stable_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(stable_stringify)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(values) => {
            let mut keys = values.keys().collect::<Vec<_>>();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        stable_stringify(&values[key])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}

fn query_error(message: &str, issues: Vec<Value>) -> (StatusCode, Value) {
    if let Some(cursor_issue) = issues
        .iter()
        .find(|issue| issue.get("path") == Some(&json!(["page", "after"])))
    {
        let conflict = cursor_issue.get("message").and_then(Value::as_str)
            == Some("Cursor does not match the normalized query");
        let code = if conflict {
            "TRACE_QUERY_CURSOR_CONFLICT"
        } else {
            "TRACE_QUERY_CURSOR_MALFORMED"
        };
        let text = if conflict {
            "The cursor does not match the query"
        } else {
            "The query cursor is malformed"
        };
        return (
            if conflict {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            },
            json!({"code":code,"message":text}),
        );
    }
    validation_error(message, issues)
}

fn validation_error(message: &str, issues: Vec<Value>) -> (StatusCode, Value) {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({"code":"TRACE_QUERY_INVALID","message":message,"issues":issues}),
    )
}

fn issue(path: Vec<Value>, message: &str) -> Value {
    json!({"code":"invalid_request","path":path,"message":message})
}

fn path_with(path: &[Value], tail: &str) -> Vec<Value> {
    let mut out = path.to_vec();
    out.push(json!(tail));
    out
}

fn strict_keys(
    object: &Map<String, Value>,
    allowed: &[&str],
    path: &[Value],
    issues: &mut Vec<Value>,
) {
    for key in object.keys().filter(|key| !allowed.contains(&key.as_str())) {
        let mut at = path.to_vec();
        at.push(json!(key));
        issues.push(issue(at, "Unrecognized key"));
    }
}
