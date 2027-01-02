use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::js_date::{
    MAX_TIME_CLIP, instant_from_local_wall_time, local_wall_time, parse_js_date, to_iso_string,
};
use scarlett_runtime::pg::workflow_summary_list::{
    PublicWorkflowRunFilter, WorkflowRunListError, WorkflowRunListTime,
    list_public_v2_workflow_runs, list_public_v2_workflow_runs_with_header_owner,
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::io::{self, Write};

use super::super::{
    factory_js_text::js_number, factory_scarlett_api_workflows::NATIVE_ORIGIN, native_json,
    native_raw_json,
};

const MAX_QUERY_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const FIELDS: [&str; 9] = [
    "page",
    "perPage",
    "offset",
    "limit",
    "fromDate",
    "toDate",
    "resourceId",
    "status",
    "summary",
];
const STATUSES: [&str; 11] = [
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
const STATUS_ISSUE: &str = "Invalid option: expected one of \"running\"|\"waiting\"|\"suspended\"|\"success\"|\"failed\"|\"canceled\"|\"pending\"|\"bailed\"|\"tripwire\"|\"paused\"|\"skipped\"";
const DATE_ISSUE: &str = "Invalid input: expected date, received Date";

#[derive(Default)]
enum Field {
    #[default]
    Missing,
    One(String),
    Repeated,
    JoinedDate(String),
}

#[derive(Clone, Copy, Default)]
enum PageSelection {
    #[default]
    Missing,
    Page(i64),
    Offset(i64),
}

#[derive(Default)]
pub(in super::super) struct RunList {
    page: PageSelection,
    limit: Option<i64>,
    from_date: Option<i64>,
    to_date: Option<i64>,
    resource_id: Option<String>,
    status: Option<String>,
    summary: bool,
}

impl RunList {
    pub(in super::super) fn pagination(
        &self,
        headers: &HeaderMap,
    ) -> Result<Option<(i64, i64)>, Response> {
        let Some(limit) = self.limit else {
            return Ok(None);
        };
        if limit == 0 {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "perPage must be a positive integer",
                headers,
            ));
        }
        let page = match self.page {
            PageSelection::Missing => return Ok(None),
            PageSelection::Page(page) => page,
            PageSelection::Offset(offset) => offset / limit,
        };
        let offset = page
            .checked_mul(limit)
            .filter(|offset| *offset <= MAX_SAFE_INTEGER)
            .ok_or_else(|| {
                error(
                    StatusCode::BAD_REQUEST,
                    "Workflow run page offset exceeds the safe integer range",
                    headers,
                )
            })?;
        Ok(Some((limit, offset)))
    }
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}

fn fields(query: &str) -> [Field; FIELDS.len()] {
    let mut fields = std::array::from_fn(|_| Field::Missing);
    let mut bracket_groups =
        std::array::from_fn::<_, { FIELDS.len() }, _>(|_| serde_json::Map::new());
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if let Some((name, slot)) = FIELDS
            .iter()
            .zip(&mut fields)
            .find(|(name, _)| **name == key.as_ref())
        {
            *slot = merge_field(name, std::mem::take(slot), value.into_owned());
        } else if let Some((name, child)) = key.split_once('[')
            && let Some(child) = child.strip_suffix(']')
            && !child.is_empty()
            && !child.contains(']')
            && !matches!(child, "__proto__" | "prototype" | "constructor")
            && let Some((_, group)) = FIELDS
                .iter()
                .zip(&mut bracket_groups)
                .find(|(field, _)| **field == name)
        {
            group
                .entry(child)
                .or_insert_with(|| Value::String(value.into_owned()));
        }
    }
    for (field, group) in fields.iter_mut().zip(bracket_groups) {
        if matches!(field, Field::Missing) && !group.is_empty() {
            *field = Field::One(Value::Object(group).to_string());
        }
    }
    fields
}

fn merge_field(name: &str, previous: Field, value: String) -> Field {
    match previous {
        Field::Missing => Field::One(value),
        Field::One(mut text) | Field::JoinedDate(mut text)
            if matches!(name, "fromDate" | "toDate") =>
        {
            text.push(',');
            text.push_str(&value);
            Field::JoinedDate(text)
        }
        _ => Field::Repeated,
    }
}

fn pagination_number(value: &str, issue: &mut impl FnMut(&'static str)) -> Option<i64> {
    let number = js_number(Some(value));
    if !number.is_finite() || number.fract() != 0.0 || number > MAX_SAFE_INTEGER as f64 {
        issue(if number.is_nan() {
            "Invalid input: expected number, received NaN"
        } else if number == f64::INFINITY {
            "Invalid input: expected number, received Infinity"
        } else if number == f64::NEG_INFINITY {
            "Invalid input: expected number, received -Infinity"
        } else if number.fract() != 0.0 {
            "Invalid input: expected int, received number"
        } else {
            "Too big: expected int to be <=9007199254740991"
        });
        return None;
    }
    if number < -(MAX_SAFE_INTEGER as f64) {
        issue("Too small: expected int to be >=-9007199254740991");
    }
    if number < 0.0 {
        issue("Too small: expected number to be >=0");
        return None;
    }
    Some(number as i64)
}

fn repeated_issue(field: &str) -> &'static str {
    match field {
        "fromDate" | "toDate" => DATE_ISSUE,
        "resourceId" => "Invalid input: expected string, received array",
        "status" => STATUS_ISSUE,
        "summary" => "Invalid input: expected boolean, received array",
        _ => "Invalid input: expected number, received NaN",
    }
}

fn parse_field(
    params: &mut RunList,
    field: &str,
    value: String,
    issue: &mut impl FnMut(&'static str),
) {
    let text = value.as_str();
    match field {
        "page" | "offset" => {
            let number = pagination_number(text, issue);
            if field == "page" || matches!(params.page, PageSelection::Missing) {
                params.page = number.map_or(PageSelection::Missing, |number| {
                    if field == "page" {
                        PageSelection::Page(number)
                    } else {
                        PageSelection::Offset(number)
                    }
                });
            }
        }
        "perPage" | "limit" => {
            let limit = pagination_number(text, issue);
            if field == "perPage" && limit.is_some_and(|limit| limit > 100) {
                issue("Too big: expected number to be <=100");
            } else if field == "perPage" || params.limit.is_none() {
                params.limit = limit;
            }
        }
        "fromDate" | "toDate" => match parse_js_date(text) {
            Some(date) if field == "fromDate" => params.from_date = Some(date),
            Some(date) => params.to_date = Some(date),
            None => issue(DATE_ISSUE),
        },
        "resourceId" => params.resource_id = Some(value),
        "status" if STATUSES.contains(&text) => params.status = Some(value),
        "status" => issue(STATUS_ISSUE),
        "summary" if matches!(text, "true" | "false") => params.summary = text == "true",
        _ => issue("Invalid input: expected boolean, received string"),
    }
}

pub(in super::super) fn parse(query: &str, headers: &HeaderMap) -> Result<RunList, Response> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(error(
            StatusCode::URI_TOO_LONG,
            "Workflow run list query is too large",
            headers,
        ));
    }
    let mut params = RunList::default();
    let mut issues = Vec::new();
    for (name, field) in FIELDS.into_iter().zip(fields(query)) {
        let mut issue = |message| issues.push(json!({"field":name,"message":message}));
        match field {
            Field::Missing => (),
            Field::Repeated => issue(repeated_issue(name)),
            Field::One(value) | Field::JoinedDate(value) => {
                parse_field(&mut params, name, value, &mut issue)
            }
        }
    }
    if issues.is_empty() {
        Ok(params)
    } else {
        Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":issues}),
            headers,
        ))
    }
}

pub(super) async fn list(
    pool: &PgPool,
    workflow: &str,
    params: RunList,
    owner: Option<&str>,
    project_id: &str,
    headers: &HeaderMap,
) -> Response {
    match params.pagination(headers) {
        Ok(page) => read_scoped(pool, workflow, params, page, owner, project_id, headers).await,
        Err(response) => response,
    }
}

pub(in super::super) async fn read(
    pool: &PgPool,
    workflow: &str,
    params: RunList,
    page: Option<(i64, i64)>,
    project_id: &str,
    headers: &HeaderMap,
) -> Response {
    read_scoped(pool, workflow, params, page, None, project_id, headers).await
}

async fn read_scoped(
    pool: &PgPool,
    workflow: &str,
    params: RunList,
    page: Option<(i64, i64)>,
    owner: Option<&str>,
    project_id: &str,
    headers: &HeaderMap,
) -> Response {
    let filter = PublicWorkflowRunFilter {
        workflow_name: workflow,
        project_id,
        from_ms: params.from_date.map(local_wall_time),
        to_ms: params.to_date.map(local_wall_time),
        resource_id: params.resource_id.as_deref(),
        status: params.status.as_deref(),
        summary: params.summary,
        pagination: page,
    };
    let result = if workflow == "agent-builder-template" {
        match owner {
            Some(owner) => {
                list_public_v2_workflow_runs_with_header_owner(
                    pool,
                    filter,
                    Some((super::actions::TEMPLATE_OWNER, owner)),
                )
                .await
            }
            None => return error(StatusCode::UNAUTHORIZED, "unauthorized", headers),
        }
    } else {
        list_public_v2_workflow_runs(pool, filter).await
    };
    match result {
        Ok(page) => {
            let runs = page
                .runs
                .into_iter()
                .map(|mut run| {
                    if let Some(snapshot) = run.snapshot.as_object_mut() {
                        for key in [
                            NATIVE_ORIGIN,
                            "__scarlettImportedV1Snapshot",
                            "__scarlettDisplacedNativeHistory",
                            super::TEMPLATE_OWNER,
                        ] {
                            snapshot.shift_remove(key);
                        }
                    }
                    ListRun {
                        workflow_name: run.workflow_name,
                        run_id: run.run_id,
                        snapshot: run.snapshot,
                        created_at: run.created_at.and_then(display_date),
                        updated_at: run.updated_at.and_then(display_date),
                        resource_id: run.resource_id,
                        storage_version: run.storage_version,
                    }
                })
                .collect();
            let mut bytes = ResponseBytes(Vec::new());
            let body = ListResponse {
                runs,
                total: page.total,
            };
            match serde_json::to_writer(&mut bytes, &body) {
                Ok(()) => native_raw_json(StatusCode::OK, bytes.0, headers),
                Err(_) => budget_error(headers),
            }
        }
        Err(WorkflowRunListError::Budget) => budget_error(headers),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow runs",
            headers,
        ),
    }
}

fn display_date(time: WorkflowRunListTime) -> Option<String> {
    let ms = if time.zoned {
        (-MAX_TIME_CLIP..=MAX_TIME_CLIP)
            .contains(&time.ms)
            .then_some(time.ms)?
    } else {
        instant_from_local_wall_time(time.ms)?
    };
    Some(to_iso_string(ms))
}

fn budget_error(headers: &HeaderMap) -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Workflow run list exceeds the read budget",
        headers,
    )
}

#[derive(Serialize)]
struct ListResponse {
    runs: Vec<ListRun>,
    total: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListRun {
    workflow_name: String,
    run_id: String,
    snapshot: Value,
    created_at: Option<String>,
    updated_at: Option<String>,
    resource_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    storage_version: Option<u8>,
}

struct ResponseBytes(Vec<u8>);

impl Write for ResponseBytes {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        if chunk.len() > MAX_RESPONSE_BYTES - self.0.len() {
            return Err(io::Error::other("workflow run list response budget"));
        }
        self.0.try_reserve(chunk.len()).map_err(io::Error::other)?;
        self.0.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
