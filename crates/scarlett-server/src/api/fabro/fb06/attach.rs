use std::collections::{HashMap, HashSet, VecDeque};

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use scarlett_runtime::api_runs::{self, EventSource, StreamItem, StreamPageRequest};
use uuid::Uuid;

use super::events::query;
use super::{database, internal, redactor, run_id};
use crate::api::parity::{ApiError, ApiPrincipal};
use crate::parity::stream::{FABRO_KEEP_ALIVE, FABRO_KEEP_ALIVE_EVERY, fabro_frame};

pub(super) async fn global(
    request: &Request,
    pool: &sqlx::PgPool,
) -> Result<Response, ApiError> {
    let principal = request
        .extensions()
        .get::<ApiPrincipal>()
        .ok_or_else(ApiError::unauthorized)?;
    principal.require_user()?;
    let filter = run_filter(request)?;
    let state = State {
        pool: pool.clone(),
        org: principal.org_id().to_owned(),
        projects: principal.projects().to_vec(),
        filter,
        cursors: HashMap::new(),
        pending: VecDeque::new(),
        initialized: HashSet::new(),
        last_keepalive: tokio::time::Instant::now(),
        redactor: redactor(request.headers()),
    };
    let frames = futures_util::stream::unfold(state, |mut state| async move {
        loop {
            let keepalive = tokio::time::sleep_until(
                state.last_keepalive + FABRO_KEEP_ALIVE_EVERY,
            );
            let result = tokio::select! {
                result = poll(&mut state) => result,
                () = keepalive => {
                    state.last_keepalive = tokio::time::Instant::now();
                    return Some((Ok::<_, std::convert::Infallible>(Bytes::from_static(FABRO_KEEP_ALIVE.as_bytes())), state));
                }
            };
            match result {
                Ok(Some(item)) => return Some((Ok(fabro_frame(&item, state.redactor.as_ref())), state)),
                Ok(None) => tokio::time::sleep(std::time::Duration::from_millis(250)).await,
                Err(_) => {
                    let body = serde_json::json!({"error": "event source failed", "retryable": true}).to_string();
                    return Some((Ok(Bytes::from(format!("data: {body}\n\n"))), state));
                }
            }
        }
    });
    let mut response = Response::new(Body::from_stream(frames));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    Ok(response)
}

struct State {
    pool: sqlx::PgPool,
    org: String,
    projects: Vec<Uuid>,
    filter: Option<HashSet<Uuid>>,
    cursors: HashMap<Uuid, u64>,
    pending: VecDeque<StreamItem>,
    initialized: HashSet<Uuid>,
    last_keepalive: tokio::time::Instant,
    redactor: Option<scarlett_scrub::Redactor>,
}

async fn poll(state: &mut State) -> Result<Option<StreamItem>, ApiError> {
    if let Some(item) = state.pending.pop_front() {
        return Ok(Some(item));
    }
    let rows = sqlx::query(
        "SELECT run_id, project_id FROM public.scarlett_api_runs \
         WHERE org = $1 AND project_id = ANY($2) ORDER BY run_id",
    )
    .bind(&state.org)
    .bind(&state.projects)
    .fetch_all(&state.pool)
    .await
    .map_err(database)?;
    use sqlx::Row;
    for row in rows {
        let run: Uuid = row.try_get("run_id").map_err(database)?;
        let project: Uuid = row.try_get("project_id").map_err(database)?;
        if state.filter.as_ref().is_some_and(|filter| !filter.contains(&run)) {
            continue;
        }
        let scope = api_runs::Scope::new(state.org.clone(), project.to_string())
            .map_err(super::runtime)?;
        let source = api_runs::PgEventSource::new(state.pool.clone(), scope);
        if state.initialized.insert(run) {
            let page = source
                .read_page(StreamPageRequest {
                    run,
                    after: 0,
                    limit: 1,
                })
                .await
                .map_err(internal)?;
            state.cursors.insert(run, page.head);
            continue;
        }
        let after = state.cursors.get(&run).copied().unwrap_or(0);
        let page = source
            .read_page(StreamPageRequest {
                run,
                after,
                limit: 100,
            })
            .await
            .map_err(internal)?;
        if let Some(last) = page.items.last() {
            state.cursors.insert(run, last.seq);
        }
        state.pending.extend(page.items);
        if let Some(item) = state.pending.pop_front() {
            return Ok(Some(item));
        }
    }
    Ok(None)
}

fn run_filter(request: &Request) -> Result<Option<HashSet<Uuid>>, ApiError> {
    let Some(raw) = query(request, "run_id") else {
        return Ok(None);
    };
    let mut runs = HashSet::new();
    for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        let id = run_id(part).map_err(|error| {
            ApiError::bad_request(format!("invalid run_id '{part}': {error}"))
        })?;
        runs.insert(id);
    }
    Ok((!runs.is_empty()).then_some(runs))
}
