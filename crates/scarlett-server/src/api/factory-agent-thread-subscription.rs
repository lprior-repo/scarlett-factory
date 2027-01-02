#![forbid(unsafe_code)]

use axum::{
    body::Body,
    extract::{Extension, Path, Request},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
use std::collections::HashSet;

use super::{
    ProjectReads, factory_scarlett_api_agents, factory_scarlett_api_stored_agents, native_json,
    native_raw_json,
};
use scarlett_runtime::pg::{
    memory_api::{self, MemoryScope},
    scarlett_memory::{MemoryError, Order},
};

#[path = "factory-agent-thread-subscription-replay.rs"]
mod replay;
#[cfg(test)]
#[path = "factory-agent-thread-subscription-tests.rs"]
mod tests;

const DEFAULT_HISTORY_PAGE: i64 = 40;
const MAX_HISTORY_MESSAGES: i64 = 10_000;
const HISTORY_BATCH: i64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HistoryPage {
    Default,
    Limit(i64),
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Input {
    pub resource_id: Option<String>,
    pub thread_id: String,
    pub history: Option<HistoryPage>,
    pub with_run_status: bool,
}

#[derive(Debug)]
pub(super) struct History {
    pub messages: Vec<Value>,
    pub has_more: bool,
}

pub(super) struct Target {
    pub pool: sqlx::PgPool,
    pub scope: MemoryScope,
    pub agent_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub with_run_status: bool,
}

impl Input {
    fn parse(value: &Value) -> Result<Self, &'static str> {
        let fields = value.as_object().ok_or("root")?;
        let thread_id = fields
            .get("threadId")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("threadId")?
            .to_owned();
        let resource_id = optional_string(fields.get("resourceId"), "resourceId")?;
        let with_run_status = optional_bool(fields.get("withRunStatus"), "withRunStatus")?;
        let history = match fields.get("withInitialHistory") {
            None | Some(Value::Bool(false)) => None,
            Some(Value::Bool(true)) => Some(HistoryPage::Default),
            Some(Value::Object(options)) => {
                let page = match options.get("perPage") {
                    None => HistoryPage::Default,
                    Some(Value::Bool(false)) => HistoryPage::All,
                    Some(Value::Number(value)) => {
                        let page = value
                            .as_i64()
                            .filter(|page| *page > 0 && *page <= MAX_HISTORY_MESSAGES)
                            .ok_or("withInitialHistory.perPage")?;
                        HistoryPage::Limit(page)
                    }
                    Some(_) => return Err("withInitialHistory.perPage"),
                };
                Some(page)
            }
            Some(_) => return Err("withInitialHistory"),
        };
        Ok(Self {
            resource_id,
            thread_id,
            history,
            with_run_status,
        })
    }
}

fn optional_string(
    value: Option<&Value>,
    field: &'static str,
) -> Result<Option<String>, &'static str> {
    match value {
        None => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        Some(_) => Err(field),
    }
}

fn optional_bool(value: Option<&Value>, field: &'static str) -> Result<bool, &'static str> {
    match value {
        None | Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(_) => Err(field),
    }
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if !super::local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    if !factory_scarlett_api_agents::agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Agent not found"}),
            &headers,
        );
    }
    let Some(project) = request
        .extensions()
        .get::<super::parity::ProjectScope>()
        .cloned()
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            &headers,
        );
    };
    let scope = MemoryScope::new(project.org_id(), project.project_id());
    let body = match factory_scarlett_api_stored_agents::read_body(request, &headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let input = match Input::parse(&body) {
        Ok(input) => input,
        Err(field) => return invalid(&headers, field),
    };
    match open(storage, scope, agent_id, input, &headers).await {
        Ok(response) => response,
        Err(OpenError::ThreadNotFound) => not_found(&headers),
        Err(OpenError::HistoryTooLarge) => native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Thread history is too large"}),
            &headers,
        ),
        Err(error) => {
            tracing::warn!(%error, "Could not open agent thread subscription");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error subscribing to agent thread"}),
                &headers,
            )
        }
    }
}

async fn open(
    storage: ProjectReads,
    scope: MemoryScope,
    agent_id: String,
    input: Input,
    headers: &HeaderMap,
) -> Result<Response, OpenError> {
    let thread = memory_api::get_thread(&storage.pool, &scope, &input.thread_id)
        .await
        .map_err(OpenError::Memory)?
        .ok_or(OpenError::ThreadNotFound)?;
    let stored_resource = thread
        .get("resourceId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(OpenError::ThreadNotFound)?;
    if input
        .resource_id
        .as_deref()
        .is_some_and(|resource| resource != stored_resource)
    {
        return Err(OpenError::ThreadNotFound);
    }
    let boundary = database_time(&storage.pool)
        .await
        .map_err(OpenError::Database)?;
    let history = match input.history {
        Some(page) => Some(
            load_history(
                &storage.pool,
                &scope,
                &input.thread_id,
                stored_resource,
                page,
            )
            .await
            .map_err(OpenError::Database)?,
        ),
        None => None,
    };
    let target = Target {
        pool: storage.pool,
        scope,
        agent_id,
        resource_id: stored_resource.to_owned(),
        thread_id: input.thread_id,
        with_run_status: input.with_run_status,
    };
    let subscription = replay::Subscription::new(target, boundary, history)
        .await
        .map_err(OpenError::Database)?;
    let chunks = futures_util::stream::try_unfold(subscription, |mut subscription| async move {
        let chunk = subscription.next_chunk().await.map_err(|error| {
            tracing::warn!(%error, "Agent thread subscription failed");
            std::io::Error::other("Agent thread subscription failed")
        })?;
        Ok::<_, std::io::Error>(Some((chunk, subscription)))
    });
    let mut response = native_raw_json(StatusCode::OK, Body::from_stream(chunks), headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/event-stream"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-cache"),
    );
    Ok(response)
}

#[derive(Debug)]
pub(super) enum OpenError {
    Database(sqlx::Error),
    Memory(MemoryError),
    ThreadNotFound,
    HistoryTooLarge,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(error) => error.fmt(formatter),
            Self::Memory(error) => error.fmt(formatter),
            Self::ThreadNotFound => formatter.write_str("Thread not found"),
            Self::HistoryTooLarge => formatter.write_str("Thread history is too large"),
        }
    }
}

impl std::error::Error for OpenError {}

async fn database_time(pool: &sqlx::PgPool) -> Result<chrono::DateTime<chrono::Utc>, sqlx::Error> {
    sqlx::query_scalar("SELECT now()").fetch_one(pool).await
}

async fn load_history(
    pool: &sqlx::PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
    page: HistoryPage,
) -> Result<History, OpenError> {
    match page {
        HistoryPage::All => load_all_history(pool, scope, thread_id, resource_id).await,
        HistoryPage::Default => {
            load_history_page(pool, scope, thread_id, resource_id, DEFAULT_HISTORY_PAGE).await
        }
        HistoryPage::Limit(limit) => {
            load_history_page(pool, scope, thread_id, resource_id, limit).await
        }
    }
}

async fn load_history_page(
    pool: &sqlx::PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
    limit: i64,
) -> Result<History, OpenError> {
    let mut messages = memory_api::list_messages(
        pool,
        scope,
        thread_id,
        resource_id,
        0,
        limit.saturating_add(1),
        Order::Desc,
    )
    .await
    .map_err(OpenError::Memory)?;
    let has_more = messages.len() > usize::try_from(limit).unwrap_or(usize::MAX);
    messages.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    messages.reverse();
    Ok(History { messages, has_more })
}

async fn load_all_history(
    pool: &sqlx::PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<History, OpenError> {
    let mut messages = Vec::new();
    for offset in (0..MAX_HISTORY_MESSAGES).step_by(HISTORY_BATCH as usize) {
        let mut page = memory_api::list_messages(
            pool,
            scope,
            thread_id,
            resource_id,
            offset,
            HISTORY_BATCH,
            Order::Asc,
        )
        .await
        .map_err(OpenError::Memory)?;
        let count = page.len();
        messages.append(&mut page);
        if count < HISTORY_BATCH as usize {
            return Ok(History {
                messages,
                has_more: false,
            });
        }
    }
    Err(OpenError::HistoryTooLarge)
}

pub(super) fn message_ids(messages: &[Value]) -> HashSet<String> {
    messages
        .iter()
        .filter_map(|message| message.get("id")?.as_str().map(str::to_owned))
        .collect()
}

fn invalid(headers: &HeaderMap, field: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":"Invalid input"}]}),
        headers,
    )
}

fn not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Thread not found"}),
        headers,
    )
}
