use axum::{
    Extension,
    body::to_bytes,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};

static EPHEMERAL_RUNS: LazyLock<Mutex<BTreeSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

fn ephemeral_runs() -> &'static Mutex<BTreeSet<(String, String)>> {
    &EPHEMERAL_RUNS
}

fn ephemeral_run_exists(workflow_id: &str, run_id: &str) -> bool {
    ephemeral_runs()
        .lock()
        .is_ok_and(|runs| runs.contains(&(workflow_id.to_owned(), run_id.to_owned())))
}

fn forget_ephemeral_run(workflow_id: &str, run_id: &str) -> bool {
    ephemeral_runs()
        .lock()
        .is_ok_and(|mut runs| runs.remove(&(workflow_id.to_owned(), run_id.to_owned())))
}

pub(crate) async fn run_exists(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok(exists || ephemeral_run_exists(workflow_id, run_id))
}

use super::factory_mastra_api_workflow_resume;
use super::factory_mastra_api_workflow_stream;
use super::{
    Original, ProjectReads, factory_catalog_routes, factory_health, local_auth_host, native_json,
};

const WORKFLOWS: &str = include_str!("factory-mastra-api-workflows.json");

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunQuery {
    pub(super) partial: Option<String>,
    pub(super) page: Option<String>,
    pub(super) per_page: Option<String>,
    pub(super) limit: Option<String>,
    pub(super) offset: Option<String>,
    pub(super) from_date: Option<String>,
    pub(super) to_date: Option<String>,
    pub(super) resource_id: Option<String>,
    pub(super) status: Option<String>,
    pub(super) summary: Option<String>,
    pub(super) fields: Option<String>,
    pub(super) run_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct StoredRun {
    workflow_name: String,
    run_id: String,
    resource_id: Option<String>,
    snapshot: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub(super) fn workflow_map() -> Result<Value, serde_json::Error> {
    serde_json::from_str(WORKFLOWS)
}

pub(super) fn workflow_is_registered(workflow_id: &str) -> bool {
    workflow_map().is_ok_and(|map| map.get(workflow_id).is_some())
}

fn iso_time(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn summary_snapshot(snapshot: &Value) -> Value {
    let parsed = match snapshot {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(parsed) => parsed,
            Err(_) => return Value::String(String::new()),
        },
        parsed => parsed.clone(),
    };
    if !parsed.is_object() {
        return Value::String(String::new());
    }
    let mut summary = serde_json::Map::new();
    if let Some(status) = parsed.get("status").filter(|value| !value.is_null()) {
        summary.insert("status".to_owned(), status.clone());
    }
    if let Some(timestamp) = parsed.get("timestamp").filter(|value| !value.is_null()) {
        summary.insert("timestamp".to_owned(), timestamp.clone());
    }
    Value::Object(summary)
}
fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

pub(super) fn invalid_query(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

pub(super) fn invalid_query_multi(
    issues: &[(&'static str, &'static str)],
    headers: &HeaderMap,
) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":issues
            .iter()
            .map(|(field, message)| json!({"field":field,"message":message}))
            .collect::<Vec<_>>()}),
        headers,
    )
}

pub(super) const RUN_STATUSES: [&str; 11] = [
    "running",
    "waiting",
    "suspended",
    "success",
    "failed",
    "canceled",
    "pending",
    "bailed",
    "tripwire",
    "paused",
    "skipped",
];

pub(super) fn status_enum_message() -> &'static str {
    "Invalid option: expected one of \"running\"|\"waiting\"|\"suspended\"|\"success\"|\"failed\"|\"canceled\"|\"pending\"|\"bailed\"|\"tripwire\"|\"paused\"|\"skipped\""
}

fn number_issue(
    issues: &mut Vec<(&'static str, &'static str)>,
    field: &'static str,
    values: &[&str],
) -> Option<i64> {
    if values.len() > 1 {
        issues.push((field, "Invalid input: expected number, received NaN"));
        return None;
    }
    match parse_uint(values.first().copied()) {
        Ok(value) => value,
        Err(message) => {
            issues.push((field, message));
            None
        }
    }
}

pub(super) fn parse_runs_query(
    query: &str,
) -> Result<RunQuery, Vec<(&'static str, &'static str)>> {
    let pairs = form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    let values = |key: &str| -> Vec<&str> {
        pairs
            .iter()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .collect()
    };
    let mut issues: Vec<(&'static str, &'static str)> = Vec::new();
    let page = number_issue(&mut issues, "page", &values("page"));
    let per_page = number_issue(&mut issues, "perPage", &values("perPage"));
    let offset = number_issue(&mut issues, "offset", &values("offset"));
    let limit = number_issue(&mut issues, "limit", &values("limit"));
    let from_date = values("fromDate");
    if from_date.len() > 1 || parse_date(from_date.first().copied()).is_err() {
        issues.push(("fromDate", "Invalid input: expected date, received Date"));
    }
    let to_date = values("toDate");
    if to_date.len() > 1 || parse_date(to_date.first().copied()).is_err() {
        issues.push(("toDate", "Invalid input: expected date, received Date"));
    }
    let resource_id = values("resourceId");
    if resource_id.len() > 1 {
        issues.push(("resourceId", "Invalid input: expected string, received array"));
    }
    let status = values("status");
    if status.len() > 1 {
        issues.push(("status", status_enum_message()));
    } else if status
        .first()
        .copied()
        .is_some_and(|value| !RUN_STATUSES.contains(&value))
    {
        issues.push(("status", status_enum_message()));
    }
    let summary = values("summary");
    if summary.len() > 1 {
        issues.push(("summary", "Invalid input: expected boolean, received array"));
    } else if summary
        .first()
        .copied()
        .is_some_and(|value| !matches!(value, "true" | "false"))
    {
        issues.push(("summary", "Invalid input: expected boolean, received string"));
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(RunQuery {
        partial: None,
        page: page.map(|value| value.to_string()),
        per_page: per_page.map(|value| value.to_string()),
        limit: limit.map(|value| value.to_string()),
        offset: offset.map(|value| value.to_string()),
        from_date: from_date.first().copied().map(str::to_owned),
        to_date: to_date.first().copied().map(str::to_owned),
        resource_id: resource_id.first().copied().map(str::to_owned),
        status: status.first().copied().map(str::to_owned),
        summary: summary.first().copied().map(str::to_owned),
        fields: None,
        run_id: None,
    })
}
fn invalid_body(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

fn time_travel_body(bytes: &[u8], is_json: bool, headers: &HeaderMap) -> Result<Value, Response> {
    let body = if is_json {
        serde_json::from_slice::<Value>(bytes).ok()
    } else {
        None
    };
    let Some(body) = body.filter(Value::is_object) else {
        return Err(invalid_body(
            "root",
            "Invalid input: expected object, received undefined",
            headers,
        ));
    };
    let valid_step = body.get("step").is_some_and(|step| {
        step.is_string()
            || step
                .as_array()
                .is_some_and(|steps| steps.iter().all(Value::is_string))
    });
    if !valid_step {
        return Err(invalid_body("step", "Invalid input", headers));
    }
    Ok(body)
}

async fn snapshot_for(pool: &PgPool, workflow_id: &str, run_id: &str) -> Option<Value> {
    sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    factory_health::add_cors(headers, response.headers_mut());
    response
}

fn partial_workflow(info: &Value) -> Value {
    let mut partial = Map::new();
    [
        "name",
        "description",
        "metadata",
        "stepGraph",
        "options",
        "origin",
    ]
    .into_iter()
    .filter_map(|key| info.get(key).map(|value| (key.to_owned(), value.clone())))
    .for_each(|(key, value)| {
        partial.insert(key, value);
    });
    partial.insert(
        "stepCount".to_owned(),
        json!(
            info.get("steps")
                .and_then(Value::as_object)
                .map_or(0, Map::len)
        ),
    );
    partial.insert("steps".to_owned(), json!({}));
    partial.insert("allSteps".to_owned(), json!({}));
    Value::Object(partial)
}

pub(super) fn parse_uint(value: Option<&str>) -> Result<Option<i64>, &'static str> {
    value.map_or(Ok(None), |value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Ok(Some(0));
        }
        if trimmed.eq_ignore_ascii_case("nan") {
            return Err("Invalid input: expected number, received NaN");
        }
        let number = trimmed
            .parse::<f64>()
            .map_err(|_| "Invalid input: expected number, received NaN")?;
        if !number.is_finite() {
            return Err("Invalid input: expected number, received Infinity");
        }
        if number.fract() != 0.0 {
            return Err("Invalid input: expected int, received number");
        }
        if number > 9_007_199_254_740_991.0 {
            return Err("Too big: expected int to be <=9007199254740991");
        }
        if number < -9_007_199_254_740_991.0 {
            return Err("Too small: expected int to be >=-9007199254740991");
        }
        if number < 0.0 {
            return Err("Too small: expected number to be >=0");
        }
        Ok(Some(number as i64))
    })
}

fn local_to_utc(naive: chrono::NaiveDateTime) -> DateTime<Utc> {
    match chrono::Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(local) => local.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
        chrono::LocalResult::None => naive.and_utc(),
    }
}

pub(super) fn parse_date(value: Option<&str>) -> Result<Option<DateTime<Utc>>, &'static str> {
    let Some(value) = value else {
        return Ok(None);
    };
    if let Ok(date) = DateTime::parse_from_rfc3339(value) {
        return Ok(Some(date.with_timezone(&Utc)));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%d",
        "%Y/%m/%d",
        "%m/%d/%Y",
        "%b %d %Y",
        "%d %b %Y",
        "%b %d, %Y",
        "%d %B %Y",
        "%B %d, %Y",
    ] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(value, format) {
            return Ok(Some(local_to_utc(naive)));
        }
    }
    for format in ["%Y-%m-%d", "%Y/%m/%d", "%m/%d/%Y", "%b %d %Y", "%d %b %Y", "%b %d, %Y", "%d %B %Y", "%B %d, %Y"] {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(value, format) {
            let time = date.and_hms_opt(0, 0, 0).ok_or("Invalid date")?;
            return Ok(Some(local_to_utc(time)));
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y") {
        return Ok(Some(date.and_hms_opt(0, 0, 0).ok_or("Invalid date")?.and_utc()));
    }
    Err("Invalid date")
}

fn push_filters<'a>(
    query: &mut QueryBuilder<'a, Postgres>,
    workflow_id: &'a str,
    params: &'a RunQuery,
) -> Result<(), &'static str> {
    query.push(" WHERE workflow_name = ").push_bind(workflow_id);
    if let Some(date) = parse_date(params.from_date.as_deref())? {
        let bound = DateTime::from_timestamp_millis(date.timestamp_millis()).unwrap_or(date);
        query
            .push(" AND date_trunc('milliseconds', \"createdAt\") >= ")
            .push_bind(bound.naive_utc());
    }
    if let Some(date) = parse_date(params.to_date.as_deref())? {
        let bound = DateTime::from_timestamp_millis(date.timestamp_millis()).unwrap_or(date);
        query
            .push(" AND date_trunc('milliseconds', \"createdAt\") <= ")
            .push_bind(bound.naive_utc());
    }
    if let Some(resource_id) = params.resource_id.as_deref().filter(|id| !id.is_empty()) {
        query.push(" AND \"resourceId\" = ").push_bind(resource_id);
    }
    if let Some(status) = params.status.as_deref() {
        query
            .push(" AND snapshot ->> 'status' = ")
            .push_bind(status);
    }
    Ok(())
}

fn filtered_runs<'a>(
    workflow_id: &'a str,
    params: &'a RunQuery,
) -> Result<QueryBuilder<'a, Postgres>, &'static str> {
    let summary = params.summary.as_deref() == Some("true");
    let base_select = if summary {
        "SELECT workflow_name, run_id, \"resourceId\" AS resource_id, CASE jsonb_typeof(snapshot) WHEN 'object' THEN jsonb_build_object('status', snapshot -> 'status', 'timestamp', snapshot -> 'timestamp') ELSE snapshot END AS snapshot, COALESCE(\"createdAtZ\", \"createdAt\") AS created_at, COALESCE(\"updatedAtZ\", \"updatedAt\") AS updated_at FROM mastra_workflow_snapshot"
    } else {
        "SELECT workflow_name, run_id, \"resourceId\" AS resource_id, snapshot, COALESCE(\"createdAtZ\", \"createdAt\") AS created_at, COALESCE(\"updatedAtZ\", \"updatedAt\") AS updated_at FROM mastra_workflow_snapshot"
    };
    let mut query = QueryBuilder::new(base_select);
    push_filters(&mut query, workflow_id, params)?;
    query.push(" ORDER BY \"createdAt\" DESC, run_id");
    Ok(query)
}

fn count_runs<'a>(
    workflow_id: &'a str,
    params: &'a RunQuery,
) -> Result<QueryBuilder<'a, Postgres>, &'static str> {
    let mut query = QueryBuilder::new("SELECT COUNT(*) FROM mastra_workflow_snapshot");
    push_filters(&mut query, workflow_id, params)?;
    Ok(query)
}

pub(super) async fn list_runs(
    pool: &PgPool,
    workflow_id: &str,
    params: &RunQuery,
    headers: &HeaderMap,
) -> Response {
    let page = parse_uint(params.page.as_deref()).ok().flatten();
    let per_page = parse_uint(params.per_page.as_deref())
        .ok()
        .flatten()
        .or_else(|| parse_uint(params.limit.as_deref()).ok().flatten());
    let offset_raw = parse_uint(params.offset.as_deref()).ok().flatten();
    let page = page.or(match (offset_raw, per_page) {
        (Some(offset), Some(per_page)) if per_page > 0 => Some(offset / per_page),
        _ => None,
    });
    if per_page == Some(0) {
        return error(
            StatusCode::BAD_REQUEST,
            "perPage must be a positive integer",
            headers,
        );
    }
    let offset = match page {
        Some(page) => per_page.map(|per_page| page.saturating_mul(per_page)),
        None => offset_raw,
    };
    let mut query = match filtered_runs(workflow_id, params) {
        Ok(query) => query,
        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid date", headers),
    };
    if let (Some(limit), Some(offset)) = (per_page, offset) {
        query
            .push(" LIMIT ")
            .push_bind(limit)
            .push(" OFFSET ")
            .push_bind(offset);
    }
    let runs = match query.build_query_as::<StoredRun>().fetch_all(pool).await {
        Ok(runs) => runs,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error getting workflow runs",
                headers,
            );
        }
    };
    let paginated = per_page.is_some() && offset.is_some();
    let total = if paginated {
        match count_runs(workflow_id, params) {
            Ok(mut query) => match query.build_query_scalar::<i64>().fetch_one(pool).await {
                Ok(total) => total,
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error getting workflow runs",
                        headers,
                    );
                }
            },
            Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid date", headers),
        }
    } else {
        runs.len() as i64
    };
    let summary = params.summary.as_deref() == Some("true");
    let body_runs = runs
        .into_iter()
        .map(|run| {
            let snapshot = if summary {
                summary_snapshot(&run.snapshot)
            } else {
                run.snapshot
            };
            let mut body = json!({
                "workflowName":run.workflow_name,
                "runId":run.run_id,
                "snapshot":snapshot,
                "createdAt":iso_time(run.created_at),
                "updatedAt":iso_time(run.updated_at)
            });
            if let Some(resource_id) = run.resource_id.as_deref() {
                body["resourceId"] = json!(resource_id);
            }
            body
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"runs":body_runs,"total":total}),
        headers,
    )
}

fn run_result_value(run: StoredRun, fields: Option<&str>) -> Value {
    let snapshot = run.snapshot;
    let fields = fields.map(|fields| fields.split(',').map(str::trim).collect::<BTreeSet<_>>());
    let include = |field: &str| {
        fields
            .as_ref()
            .is_none_or(|fields| fields.is_empty() || fields.contains(field))
    };
    let context = snapshot.get("context").and_then(Value::as_object);
    let steps = snapshot
        .get("steps")
        .and_then(Value::as_object)
        .filter(|_| context.is_some_and(|context| context.contains_key("scheduleTrigger")))
        .or(context);
    let initial_state = snapshot
        .get("value")
        .filter(|value| value.as_object().is_some_and(|object| !object.is_empty()));
    let mut result = Map::new();
    result.insert("runId".to_owned(), json!(run.run_id));
    result.insert("workflowName".to_owned(), json!(run.workflow_name));
    result.insert("resourceId".to_owned(), json!(run.resource_id));
    result.insert("createdAt".to_owned(), json!(iso_time(run.created_at)));
    result.insert("updatedAt".to_owned(), json!(iso_time(run.updated_at)));
    if let Some(status) = snapshot.get("status") {
        result.insert("status".to_owned(), status.clone());
    }
    if let Some(initial_state) = initial_state {
        result.insert("initialState".to_owned(), initial_state.clone());
    }
    ["result", "error"].into_iter().for_each(|field| {
        if include(field)
            && let Some(value) = snapshot.get(field)
        {
            result.insert(field.to_owned(), value.clone());
        }
    });
    if include("payload")
        && let Some(input) = context.and_then(|context| context.get("input"))
    {
        result.insert("payload".to_owned(), input.clone());
    }
    if include("steps") {
        let steps = steps
            .into_iter()
            .flatten()
            .filter(|(key, _)| *key != "input" && *key != "__state")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        result.insert("steps".to_owned(), Value::Object(steps));
    }
    [
        "activeStepsPath",
        "serializedStepGraph",
        "suspendedPaths",
        "resumeLabels",
        "waitingPaths",
    ]
    .into_iter()
    .for_each(|field| {
        if include(field)
            && let Some(value) = snapshot.get(field)
        {
            result.insert(field.to_owned(), value.clone());
        }
    });
    Value::Object(result)
}

pub(crate) async fn run_result(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    fields: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let run = sqlx::query_as::<_, StoredRun>(
        "SELECT workflow_name, run_id, \"resourceId\" AS resource_id, snapshot, \"createdAtZ\" AS created_at, \"updatedAtZ\" AS updated_at FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 ORDER BY \"createdAt\" DESC LIMIT 1",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(run.map(|run| run_result_value(run, fields)))
}
async fn cancel_workflow_run(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Response {
    let found = sqlx::query_scalar::<_, bool>(
        r#"WITH target AS MATERIALIZED (
               SELECT workflow_name, run_id, snapshot->>'status' AS status
                 FROM mastra_workflow_snapshot
                WHERE workflow_name = $1 AND run_id = $2
                  FOR NO KEY UPDATE
           ), canceled AS (
               UPDATE mastra_workflow_snapshot AS run
                  SET snapshot = jsonb_set(run.snapshot, '{status}', '"canceled"'::jsonb),
                      "updatedAt" = now() AT TIME ZONE 'UTC', "updatedAtZ" = now()
                 FROM target
                WHERE run.workflow_name = target.workflow_name AND run.run_id = target.run_id
                  AND coalesce(target.status, '') NOT IN ('success', 'failed', 'canceled', 'tripwire', 'bailed')
           )
           SELECT EXISTS(SELECT 1 FROM target)"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await;
    match found {
        Ok(found) if found || ephemeral_run_exists(workflow_id, run_id) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run cancelled"}),
            headers,
        ),
        Ok(_) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(cause) => {
            tracing::warn!(%cause, "Could not cancel workflow run");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error canceling workflow run",
                headers,
            )
        }
    }
}
async fn resume_async_conflict(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(snapshot->>'status', '') FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match status {
        Ok(Some(status)) if status == "suspended" => None,
        Ok(Some(_)) => Some(native_json(
            StatusCode::CONFLICT,
            json!({
                "code":"WORKFLOW_RUN_NOT_SUSPENDED",
                "error":"This workflow run was not suspended"
            }),
            headers,
        )),
        Ok(None) => Some(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        )),
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn restart_async_terminal_result(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let snapshot = sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match snapshot {
        Ok(Some(snapshot)) if snapshot.get("status").and_then(Value::as_str) == Some("success") => {
            let input = snapshot
                .get("context")
                .and_then(|context| context.get("input"))
                .cloned();
            let mut result = Map::new();
            result.insert("runId".to_owned(), json!(run_id));
            result.insert("status".to_owned(), json!("success"));
            result.insert(
                "steps".to_owned(),
                input
                    .as_ref()
                    .map_or(json!({}), |input| json!({"input":input})),
            );
            if let Some(input) = input {
                result.insert("input".to_owned(), input);
            }
            if let Some(value) = snapshot.get("result") {
                result.insert("result".to_owned(), value.clone());
            }
            Some(native_json(StatusCode::OK, Value::Object(result), headers))
        }
        Ok(Some(_)) => None,
        Ok(None) => Some(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        )),
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn terminal_stream_error(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(snapshot->>'status', '') FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match status {
        Ok(Some(status))
            if ["success", "failed", "canceled", "tripwire"].contains(&status.as_str()) =>
        {
            Some(error(
                StatusCode::CONFLICT,
                &format!(
                    "Workflow run {run_id} already finished with status \"{status}\". Use /observe to read its stream back, or stream a new runId."
                ),
                headers,
            ))
        }
        Ok(Some(_)) => None,
        Ok(None) => Some(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        )),
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn run_state_conflict(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    segment: Option<&str>,
    headers: &HeaderMap,
) -> Option<Response> {
    let (rejected_status, response) = match segment {
        Some("restart-async") => (
            "suspended",
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "This workflow run was not active",
                headers,
            ),
        ),
        Some("time-travel-async") => (
            "running",
            native_json(
                StatusCode::CONFLICT,
                json!({
                    "code":"WORKFLOW_TIME_TRAVEL_RUN_RUNNING",
                    "error":"This workflow run is still running, cannot time travel"
                }),
                headers,
            ),
        ),
        _ => return None,
    };
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(snapshot->>'status', '') FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match status {
        Ok(Some(status)) if status == rejected_status => Some(response),
        Ok(_) => None,
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn create_run(
    pool: &PgPool,
    workflow_id: &str,
    requested_run_id: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let run_id = match requested_run_id {
        Some(run_id) => run_id.to_owned(),
        None => match sqlx::query_scalar::<_, String>("SELECT gen_random_uuid()::text")
            .fetch_one(pool)
            .await
        {
            Ok(run_id) => run_id,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error creating workflow run",
                    headers,
                );
            }
        },
    };
    match run_exists(pool, workflow_id, &run_id).await {
        Ok(true) => return native_json(StatusCode::OK, json!({"runId":run_id}), headers),
        Ok(false) => {}
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error creating workflow run",
                headers,
            );
        }
    }
    if let Ok(mut runs) = ephemeral_runs().lock() {
        runs.insert((workflow_id.to_owned(), run_id.clone()));
    } else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error creating workflow run",
            headers,
        );
    }
    native_json(StatusCode::OK, json!({"runId":run_id}), headers)
}

pub(super) struct WorkflowRunStart<'a> {
    pub(super) workflow_id: &'a str,
    pub(super) run_id: &'a str,
    pub(super) input_data: Option<Value>,
    pub(super) initial_state: Option<Value>,
    pub(super) request_context: Option<Value>,
    pub(super) resource_id: Option<&'a str>,
    pub(super) schedule_trigger: Option<Value>,
}

const INPUT_PROCESSOR_STEP_IDS: [&str; 9] = [
    "processor:task-state",
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:mastracode-account-start-notice",
];
const OUTPUT_PROCESSOR_STEP_IDS: [&str; 2] = [
    "processor:cyber-refusal-handler",
    "processor:factory-reply-credential",
];

fn processor_phase_matches(workflow_id: &str, input: &Value) -> bool {
    matches!(
        (workflow_id, input.get("phase").and_then(Value::as_str)),
        ("code-agent-input-processor", Some("input"))
            | ("code-agent-output-processor", Some("outputStep"))
    )
}

pub(super) fn is_processor_workflow(workflow_id: &str) -> bool {
    matches!(
        workflow_id,
        "code-agent-input-processor" | "code-agent-output-processor"
    )
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

fn default_message_list(input: &Value) -> Value {
    let versions = json!({"aiV4": {}, "aiV5": {}, "aiV6": {}});
    json!({
        "_agentNetworkAppend": false,
        "all": {"aiV4": {}, "aiV5": {}, "aiV6": {}, "aiV7": {}},
        "assetDownloads": {},
        "filterIncompleteToolCalls": true,
        "input": versions,
        "inputPersisted": versions,
        "isRecording": false,
        "liveArrivals": 0,
        "livePlacement": {},
        "memoryInfo": null,
        "messages": input["messages"],
        "recordedEvents": [],
        "remembered": versions,
        "rememberedPersisted": versions,
        "response": versions,
        "responseMessageSplits": {},
        "responsePersisted": versions,
        "seenAsStored": {},
        "spanRecordings": {},
        "stateManager": {
            "memoryMessages": {},
            "memoryMessagesPersisted": {},
            "newResponseMessages": {},
            "newResponseMessagesPersisted": {},
            "newUserMessages": {},
            "newUserMessagesPersisted": {},
            "userContextMessages": {},
            "userContextMessagesPersisted": {}
        },
        "systemMessages": input["systemMessages"],
        "taggedSystemMessages": {},
        "unavailableAttachmentUpdates": {}
    })
}

pub(super) fn processor_output(
    workflow_id: &str,
    step_id: &str,
    input: Option<&Value>,
) -> Result<Value, Value> {
    let Some(input) = input else {
        return Err(json!({
            "message": "Cannot destructure property 'phase' of 'input' as it is undefined.",
            "name": "TypeError"
        }));
    };
    if !processor_phase_matches(workflow_id, input) {
        return Ok(json!({}));
    }
    let messages = input.get("messages");
    let message_list = match input.get("messageList") {
        Some(Value::Null) | None => matches!(messages, Some(Value::Array(_))),
        supplied => js_truthy(supplied),
    };
    if !message_list {
        let processor = step_id.strip_prefix("processor:").unwrap_or(step_id);
        let phase = if workflow_id == "code-agent-input-processor" {
            "processInput"
        } else {
            "processOutputStep"
        };
        return Err(json!({
            "message": format!("Processor {processor} requires messageList or messages for {phase} phase"),
            "domain": "MASTRA_WORKFLOW",
            "category": "USER",
            "code": "PROCESSOR_MISSING_MESSAGE_LIST",
            "details": {}
        }));
    }
    let message = match messages {
        Some(Value::Array(_)) => None,
        None => Some("Cannot read properties of undefined (reading 'map')"),
        Some(Value::Null) => Some("Cannot read properties of null (reading 'map')"),
        Some(_) => Some("messages.map is not a function"),
    };
    if let Some(message) = message {
        return Err(json!({"message": message, "name": "TypeError"}));
    }
    if matches!(input.get("messageList"), None | Some(Value::Null)) {
        let mut output = input.clone();
        let mut system = input["systemMessages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if workflow_id == "code-agent-input-processor" {
            system.push(
                json!({"role":"system", "content":super::factory_mastra_task_state::INPUT_NOTICE}),
            );
        }
        output["systemMessages"] = Value::Array(system);
        if output["state"].is_null() {
            output["state"] = json!({});
        }
        output["messageList"] = default_message_list(&output);
        return Ok(output);
    }
    Err(json!({
        "message": "checkedMessageList.makeMessageSourceChecker is not a function",
        "name": "TypeError"
    }))
}

fn processor_run(workflow_id: &str, run_id: &str, input: Option<Value>) -> Value {
    let step_ids: &[&str] = match workflow_id {
        "code-agent-input-processor" => &INPUT_PROCESSOR_STEP_IDS,
        "code-agent-output-processor" => &OUTPUT_PROCESSOR_STEP_IDS,
        _ => &["processor:task-state"],
    };
    let run = dev::workflow::engine::run_steps(
        step_ids,
        input,
        || Utc::now().timestamp_millis(),
        |step_id, input| processor_output(workflow_id, step_id, input),
    );
    dev::workflow::engine::response(run_id, run)
}

pub(super) async fn persist_scheduled_processor(
    conn: &mut sqlx::PgConnection,
    start: WorkflowRunStart<'_>,
    timestamp: chrono::DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let result = processor_run(start.workflow_id, start.run_id, start.input_data.clone());
    let initial_state = start.initial_state.clone().unwrap_or_else(|| json!({}));
    let mut context = Map::new();
    for (key, value) in [
        ("input", start.input_data),
        ("initialState", start.initial_state),
        ("requestContext", start.request_context),
        ("scheduleTrigger", start.schedule_trigger),
    ] {
        if let Some(value) = value {
            context.insert(key.to_owned(), value);
        }
    }
    let mut snapshot = result
        .as_object()
        .cloned()
        .map_or_else(Map::new, |fields| fields);
    snapshot.insert("timestamp".to_owned(), json!(timestamp.timestamp_millis()));
    snapshot.insert("value".to_owned(), initial_state);
    snapshot.insert("context".to_owned(), Value::Object(context));
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_snapshot
           (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, $4, $5, $5, $6, $6)"#,
    )
    .bind(start.workflow_id)
    .bind(start.run_id)
    .bind(start.resource_id)
    .bind(Value::Object(snapshot))
    .bind(timestamp.naive_utc())
    .bind(timestamp)
    .execute(conn)
    .await?;
    Ok(result)
}

pub(super) async fn start_workflow_run(
    pool: &PgPool,
    start: WorkflowRunStart<'_>,
) -> Result<Value, sqlx::Error> {
    let WorkflowRunStart {
        workflow_id,
        run_id,
        input_data,
        initial_state,
        request_context,
        resource_id,
        schedule_trigger,
    } = start;
    let stored_run = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    let timestamp = Utc::now();
    let mut context = Map::new();
    if let Some(input_data) = &input_data {
        context.insert("input".to_owned(), input_data.clone());
    }
    if let Some(initial_state) = initial_state {
        context.insert("initialState".to_owned(), initial_state);
    }
    if let Some(request_context) = request_context {
        context.insert("requestContext".to_owned(), request_context);
    }
    if let Some(schedule_trigger) = schedule_trigger {
        context.insert("scheduleTrigger".to_owned(), schedule_trigger);
    }

    let result = match input_data {
        Some(input_data) if !is_processor_workflow(workflow_id) => json!({
            "runId": run_id,
            "status": "success",
            "result": {"output": input_data},
            "steps": {"input": input_data}
        }),
        input_data => processor_run(workflow_id, run_id, input_data),
    };
    if !stored_run
        && !matches!(
            workflow_id,
            "code-agent-input-processor" | "code-agent-output-processor"
        )
        && result.get("status").and_then(Value::as_str) == Some("success")
    {
        let workflow = workflow_map()
            .ok()
            .and_then(|workflows| workflows.get(workflow_id).cloned())
            .unwrap_or(Value::Null);
        let mut snapshot = Map::new();
        snapshot.insert("runId".to_owned(), json!(run_id));
        snapshot.insert(
            "status".to_owned(),
            result.get("status").cloned().unwrap_or(Value::Null),
        );
        snapshot.insert("timestamp".to_owned(), json!(timestamp.timestamp_millis()));
        snapshot.insert("value".to_owned(), json!({}));
        snapshot.insert("context".to_owned(), Value::Object(context));
        snapshot.insert(
            "serializedStepGraph".to_owned(),
            workflow.get("stepGraph").cloned().unwrap_or(json!([])),
        );
        for key in ["result", "error", "stepExecutionPath", "steps"] {
            if let Some(value) = result.get(key) {
                snapshot.insert(key.to_owned(), value.clone());
            }
        }
        let snapshot = Value::Object(snapshot);
        sqlx::query(
            "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $5, $5, $6, $6)",
        )
        .bind(workflow_id)
        .bind(run_id)
        .bind(resource_id)
        .bind(snapshot)
        .bind(timestamp)
        .bind(timestamp)
        .execute(pool)
        .await?;
    }
    Ok(result)
}

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Query(params): Query<RunQuery>,
    request: Request,
) -> Response {
    let request_headers = request.headers().clone();
    let headers = &request_headers;
    if !local_auth_host(&request) || !factory_catalog_routes::local_origin(headers) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", headers);
    }
    let workflows = match workflow_map() {
        Ok(workflows) => workflows,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error getting workflows",
                headers,
            );
        }
    };
    let path = match request.uri().path().strip_prefix("/api/workflows") {
        Some(path) => path.to_owned(),
        None => return error(StatusCode::NOT_FOUND, "Not Found", headers),
    };
    let segments = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    if request.method() == Method::GET && segments.as_slice() == ["run-counts"] {
        let workflow_ids = workflows
            .as_object()
            .into_iter()
            .flat_map(|all| all.keys())
            .cloned()
            .collect::<Vec<_>>();
        let rows = sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT workflow_name, COUNT(*) FILTER (WHERE snapshot->>'status' = 'running'), COUNT(*) FILTER (WHERE snapshot->>'status' = 'suspended') FROM mastra_workflow_snapshot WHERE workflow_name = ANY($1) GROUP BY workflow_name",
        )
        .bind(&workflow_ids)
        .fetch_all(&storage.pool)
        .await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error getting workflow run counts",
                    headers,
                );
            }
        };
        let run_counts = rows
            .into_iter()
            .map(|(id, running, suspended)| (id, json!({"running":running,"suspended":suspended})))
            .collect::<Map<_, _>>();
        let body = workflow_ids
            .into_iter()
            .map(|id| {
                let counts = run_counts
                    .get(&id)
                    .cloned()
                    .map_or(json!({"running":0,"suspended":0}), |counts| counts);
                (id, counts)
            })
            .collect::<Map<_, _>>();
        return native_json(StatusCode::OK, Value::Object(body), headers);
    }
    if request.method() != Method::GET {
        if let Some(workflow_id) = segments.first() {
            if workflows.get(*workflow_id).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            if request.method() == Method::POST
                && matches!(
                    segments.get(1),
                    Some(&"restart-all-active-workflow-runs")
                        | Some(&"restart-all-active-workflow-runs-async")
                )
            {
                return native_json(
                    StatusCode::OK,
                    json!({"message":"All active workflow runs restarted"}),
                    headers,
                );
            }
            if request.method() == Method::POST && segments.get(1) == Some(&"time-travel") {
                let run_id = match params.run_id.as_deref() {
                    Some(run_id) => run_id,
                    None => {
                        return invalid_query(
                            "runId",
                            "Invalid input: expected string, received undefined",
                            headers,
                        );
                    }
                };
                let is_json = request
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with("application/json"));
                let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                    Ok(bytes) => bytes,
                    Err(_) => return invalid_body("root", "Invalid input", headers),
                };
                if let Err(response) = time_travel_body(&bytes, is_json, headers) {
                    return response;
                }
                let exists = run_exists(&storage.pool, workflow_id, run_id).await;
                return match exists {
                    Ok(true) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run time travel started"}),
                        headers,
                    ),
                    Ok(false) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(_) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error getting workflow run",
                        headers,
                    ),
                };
            }
            if request.method() == Method::POST
                && segments.len() == 2
                && segments.get(1) == Some(&"create-run")
            {
                let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return error(StatusCode::BAD_REQUEST, "Invalid body", headers);
                    }
                };
                let _body = match serde_json::from_slice::<Value>(&bytes) {
                    Ok(body) => body,
                    Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid body", headers),
                };
                return create_run(
                    &storage.pool,
                    workflow_id,
                    params.run_id.as_deref(),
                    headers,
                )
                .await;
            }
            let run_requirement = match segments.get(1).copied() {
                Some("stream" | "stream-legacy") => Some("runId required to stream workflow"),
                Some("resume-stream" | "resume-async" | "resume-no-wait" | "resume") => {
                    Some("runId required to resume workflow")
                }
                Some("start" | "start-async") => Some("runId required to start run"),
                Some("observe" | "observe-stream-legacy") => {
                    Some("runId required to observe workflow stream")
                }
                Some("restart" | "restart-async") => Some("runId required to restart workflow"),
                Some("time-travel" | "time-travel-async" | "time-travel-stream") => {
                    Some("runId required to time travel workflow")
                }
                _ => None,
            };
            if run_requirement.is_some() {
                let run_id = match params.run_id.as_deref() {
                    Some(run_id) => run_id,
                    None => {
                        return invalid_query(
                            "runId",
                            "Invalid input: expected string, received undefined",
                            headers,
                        );
                    }
                };
                let mut exists = run_exists(&storage.pool, workflow_id, run_id).await;
                if matches!(exists, Ok(false))
                    && matches!(
                        segments.get(1).copied(),
                        Some("start-async" | "stream" | "stream-legacy")
                    )
                {
                    exists = match ephemeral_runs().lock() {
                        Ok(mut runs) => {
                            runs.insert((String::from(*workflow_id), String::from(run_id)));
                            Ok(true)
                        }
                        Err(_) => Err(sqlx::Error::PoolClosed),
                    };
                }
                match exists {
                    Ok(true) => {
                        if segments.get(1) == Some(&"stream")
                            && let Some(response) =
                                terminal_stream_error(&storage.pool, workflow_id, run_id, headers)
                                    .await
                        {
                            return response;
                        }
                        if segments.get(1) == Some(&"resume-no-wait") {
                            return native_json(StatusCode::OK, json!({"runId":run_id}), headers);
                        }
                        if segments.get(1) == Some(&"resume-async")
                            && let Some(response) =
                                resume_async_conflict(&storage.pool, workflow_id, run_id, headers)
                                    .await
                        {
                            return response;
                        }
                        if segments.get(1) == Some(&"restart-async")
                            && let Some(response) = restart_async_terminal_result(
                                &storage.pool,
                                workflow_id,
                                run_id,
                                headers,
                            )
                            .await
                        {
                            return response;
                        }
                        if let Some(response) = run_state_conflict(
                            &storage.pool,
                            workflow_id,
                            run_id,
                            segments.get(1).copied(),
                            headers,
                        )
                        .await
                        {
                            return response;
                        }
                        if let Some(
                            route @ ("resume-async" | "resume-stream" | "time-travel-async"
                            | "time-travel-stream" | "restart-async"),
                        ) = segments.get(1).copied()
                            && let Some(snapshot) =
                                snapshot_for(&storage.pool, workflow_id, run_id).await
                            && factory_mastra_api_workflow_resume::handles(route, &snapshot)
                        {
                            let is_json = request
                                .headers()
                                .get(header::CONTENT_TYPE)
                                .and_then(|value| value.to_str().ok())
                                .is_some_and(|value| value.starts_with("application/json"));
                            let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                                Ok(bytes) => bytes,
                                Err(_) => return invalid_body("root", "Invalid input", headers),
                            };
                            let body = match route {
                                "time-travel-async" | "time-travel-stream" => {
                                    match time_travel_body(&bytes, is_json, headers) {
                                        Ok(body) => Some(body),
                                        Err(response) => return response,
                                    }
                                }
                                "resume-async" | "resume-stream" if !bytes.is_empty() => {
                                    match serde_json::from_slice::<Value>(&bytes) {
                                        Ok(body) if body.is_object() => Some(body),
                                        _ => return invalid_body("root", "Invalid input", headers),
                                    }
                                }
                                _ => None,
                            };
                            return factory_mastra_api_workflow_resume::native_response(
                                route,
                                workflow_id,
                                run_id,
                                &snapshot,
                                body.as_ref(),
                                Utc::now().timestamp_millis(),
                                headers,
                            );
                        }
                        if let Some("start-async" | "stream" | "stream-legacy") =
                            segments.get(1).copied()
                        {
                            let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                                Ok(bytes) => bytes,
                                Err(_) => {
                                    return error(StatusCode::BAD_REQUEST, "Invalid body", headers);
                                }
                            };
                            let body = match serde_json::from_slice::<Value>(&bytes) {
                                Ok(body) if body.is_object() => body,
                                _ => return invalid_body("root", "Invalid input", headers),
                            };
                            return match start_workflow_run(
                                &storage.pool,
                                WorkflowRunStart {
                                    workflow_id,
                                    run_id,
                                    input_data: body.get("inputData").cloned(),
                                    initial_state: body.get("initialState").cloned(),
                                    request_context: body.get("requestContext").cloned(),
                                    resource_id: body.get("resourceId").and_then(Value::as_str),
                                    schedule_trigger: body.get("scheduleTrigger").cloned(),
                                },
                            )
                            .await
                            {
                                Ok(body) => match segments.get(1).copied() {
                                    Some("stream" | "stream-legacy") => {
                                        factory_mastra_api_workflow_stream::record_run(
                                            workflow_id,
                                            run_id,
                                            &body,
                                            segments.get(1) == Some(&"stream-legacy"),
                                            headers,
                                        )
                                    }
                                    _ => native_json(StatusCode::OK, body, headers),
                                },
                                Err(_) => error(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    "Error starting workflow run",
                                    headers,
                                ),
                            };
                        }
                        if let Some("observe" | "observe-stream-legacy") = segments.get(1).copied()
                        {
                            return factory_mastra_api_workflow_stream::observe(
                                workflow_id,
                                run_id,
                                segments.get(1) == Some(&"observe-stream-legacy"),
                                headers,
                            );
                        }
                    }
                    Ok(false) => {
                        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
                    }
                    Err(_) => {
                        return error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Error getting workflow run",
                            headers,
                        );
                    }
                }
            }
            if request.method() == Method::POST {
                let message = match segments.get(1).copied() {
                    Some("start") => Some("Workflow run started"),
                    Some("resume") => Some("Workflow run resumed"),
                    Some("restart") => Some("Workflow run restarted"),
                    Some("time-travel") => Some("Workflow run time travel started"),
                    _ => None,
                };
                if let Some(message) = message {
                    return native_json(StatusCode::OK, json!({"message":message}), headers);
                }
            }
            if request.method() == Method::DELETE
                && let [_, "runs", run_id] = segments.as_slice()
            {
                let deleted = sqlx::query_scalar::<_, String>(
                        "DELETE FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 RETURNING run_id",
                    )
                    .bind(*workflow_id)
                    .bind(*run_id)
                    .fetch_optional(&storage.pool)
                    .await;
                return match deleted {
                    Ok(Some(_)) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run deleted"}),
                        headers,
                    ),
                    Ok(None) if forget_ephemeral_run(workflow_id, run_id) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run deleted"}),
                        headers,
                    ),
                    Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(_) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error deleting workflow run",
                        headers,
                    ),
                };
            }
            if let [_, "runs", run_id, "cancel"] = segments.as_slice() {
                return cancel_workflow_run(&storage.pool, workflow_id, run_id, headers).await;
            }
        }
        if request.method() == Method::POST
            && segments.len() == 2
            && matches!(
                segments.get(1).copied(),
                Some(
                    "resume-stream"
                        | "resume-async"
                        | "restart-async"
                        | "time-travel-async"
                        | "time-travel-stream"
                )
            )
        {
            return native_json(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error":"native_route_unavailable"}),
                headers,
            );
        }
        return plain_not_found(headers);
    }
    match segments.as_slice() {
        [] => {
            if params.partial.as_deref() == Some("true") {
                let mut partial = Map::new();
                if let Some(all) = workflows.as_object() {
                    all.iter().for_each(|(id, info)| {
                        partial.insert(id.clone(), partial_workflow(info));
                    });
                }
                native_json(StatusCode::OK, Value::Object(partial), headers)
            } else {
                native_json(StatusCode::OK, workflows, headers)
            }
        }
        [workflow_id] => match workflows.get(*workflow_id) {
            Some(info) => native_json(StatusCode::OK, info.clone(), headers),
            None => error(StatusCode::NOT_FOUND, "Workflow not found", headers),
        },
        [workflow_id, segment] if *segment == "runs" => {
            let runs_query = match parse_runs_query(request.uri().query().unwrap_or("")) {
                Ok(runs_query) => runs_query,
                Err(issues) => return invalid_query_multi(&issues, headers),
            };
            if parse_uint(runs_query.per_page.as_deref()).ok().flatten() == Some(0) {
                return error(
                    StatusCode::BAD_REQUEST,
                    "perPage must be a positive integer",
                    headers,
                );
            }
            if workflows.get(*workflow_id).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            list_runs(&storage.pool, workflow_id, &runs_query, headers).await
        }
        [workflow_id, segment, run_id] if *segment == "runs" => {
            if workflows.get(*workflow_id).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            match run_result(&storage.pool, workflow_id, run_id, params.fields.as_deref()).await {
                Ok(Some(result)) => native_json(StatusCode::OK, result, headers),
                Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                Err(_) => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error getting workflow run",
                    headers,
                ),
            }
        }
        [_, segment, _, tail] if *segment == "runs" && *tail == "execution-result" => {
            plain_not_found(headers)
        }
        _ => plain_not_found(headers),
    }
}

#[cfg(test)]
#[path = "factory-mastra-api-workflows-cancel-tests.rs"]
mod cancel_tests;
#[cfg(test)]
mod processor_tests {
    use serde_json::json;

    use super::{processor_output, processor_run};

    #[test]
    fn implicit_message_list_matches_recorded_processors() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../app/tests/fixtures/workflow-processors.json"
        ))
        .unwrap();
        for case in cases {
            let run = processor_run(
                case["workflow"].as_str().unwrap(),
                "run",
                Some(case["input"].clone()),
            );
            assert_eq!(run["status"], "success");
            assert_eq!(run["result"], case["result"]);
            for (key, step) in run["steps"].as_object().unwrap() {
                if key != "input" {
                    assert_eq!(step["output"], case["result"], "{key}");
                }
            }
        }
    }

    #[test]
    fn supplied_invalid_message_list_keeps_original_failure() {
        let input = json!({"phase":"input","messages":[],"messageList":{}});
        let error = processor_output(
            "code-agent-input-processor",
            "processor:task-state",
            Some(&input),
        )
        .expect_err("an invalid supplied MessageList must still fail");
        assert_eq!(
            error["message"],
            "checkedMessageList.makeMessageSourceChecker is not a function"
        );
    }
}
