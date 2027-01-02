use super::{common::*, reads::page_by_id};
use axum::response::{IntoResponse, Response, Sse, sse::Event};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::{PgPool, Row, postgres::PgRow};
use std::{
    collections::{HashSet, VecDeque},
    convert::Infallible,
    time::{Duration, Instant},
};

struct EventState {
    tenant: Tenant,
    started: Instant,
    last_keepalive: Instant,
    maximum_sequence: Option<i64>,
    pending: VecDeque<PgRow>,
    finished: bool,
}

pub(super) async fn visible_change(
    pool: &PgPool,
    state: &EventState,
    row: &PgRow,
) -> DbResult<Option<Value>> {
    let page_id = optional_string(row, "page_id")?;
    let scope_id = optional_string(row, "scope_id")?;
    let from_scope_id = optional_string(row, "from_scope_id")?;
    let ids = [page_id.as_ref(), scope_id.as_ref(), from_scope_id.as_ref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(None);
    }
    let mut readable = HashSet::new();
    for id in ids {
        let found = page_by_id(pool, &state.tenant, id).await?;
        if found.is_some() {
            readable.insert(id.clone());
        }
    }
    if readable.is_empty() {
        return Ok(None);
    }
    let mut body = json!({"kind":string(row,"kind")?,"op":string(row,"op")?,"at":date(required_date(row,"at")?)});
    if page_id.as_ref().is_some_and(|id| readable.contains(id)) {
        body["pageId"] = json!(page_id);
    }
    if scope_id.as_ref().is_some_and(|id| readable.contains(id)) {
        body["scopeId"] = json!(scope_id);
    }
    Ok(Some(body))
}

pub(super) async fn next_event(
    pool: &PgPool,
    mut state: EventState,
) -> Option<(Event, EventState)> {
    loop {
        if state.finished {
            return None;
        }
        if state.started.elapsed() >= Duration::from_secs(300) {
            state.finished = true;
            return Some((Event::default().data("[DONE]"), state));
        }
        if state.pending.is_empty() {
            let query=match state.maximum_sequence{
                Some(sequence)=>sqlx::query("SELECT * FROM scarlett_knowledge_changes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND seq>$4 ORDER BY seq ASC LIMIT 100")
                    .bind(&state.tenant.org).bind(&state.tenant.project).bind(&state.tenant.key).bind(sequence).fetch_all(pool).await,
                None=>sqlx::query("SELECT * FROM scarlett_knowledge_changes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND false")
                    .bind(&state.tenant.org).bind(&state.tenant.project).bind(&state.tenant.key).fetch_all(pool).await,
            };
            match query {
                Ok(rows) => state.pending = rows.into(),
                Err(cause) => {
                    tracing::warn!(%cause,"Knowledge stream failed");
                    state.finished = true;
                    return Some((
                        Event::default().event("error").data(
                            json!({"message":"Knowledge event stream failed","retry":true})
                                .to_string(),
                        ),
                        state,
                    ));
                }
            }
        }
        if let Some(row) = state.pending.pop_front() {
            if let Ok(sequence) = row.try_get::<i64, _>("seq") {
                state.maximum_sequence = Some(sequence);
            }
            match visible_change(pool, &state, &row).await {
                Ok(Some(body)) => return Some((Event::default().data(body.to_string()), state)),
                Ok(None) => {}
                Err(_) => {
                    tracing::warn!("Knowledge change could not be decoded");
                }
            }
            continue;
        }
        if state.last_keepalive.elapsed() >= Duration::from_secs(25) {
            state.last_keepalive = Instant::now();
            return Some((Event::default().comment("keepalive"), state));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub(super) async fn events(pool: &PgPool, tenant: Tenant) -> Response {
    let maximum=sqlx::query("SELECT COALESCE(MAX(seq),0) AS seq FROM scarlett_knowledge_changes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3")
        .bind(&tenant.org).bind(&tenant.project).bind(&tenant.key).fetch_one(pool).await;
    let maximum_sequence = match maximum {
        Ok(row) => match row.try_get::<i64, _>("seq") {
            Ok(sequence) => sequence,
            Err(cause) => return internal("Error opening Knowledge events", cause),
        },
        Err(cause) => return internal("Error opening Knowledge events", cause),
    };
    let state = EventState {
        tenant,
        started: Instant::now(),
        last_keepalive: Instant::now(),
        maximum_sequence: Some(maximum_sequence),
        pending: VecDeque::new(),
        finished: false,
    };
    let connected = futures_util::stream::once(async {
        Ok::<_, Infallible>(Event::default().comment("connected"))
    });
    let stream = connected.chain(futures_util::stream::unfold(
        (pool.clone(), state),
        |(pool, state)| async move {
            next_event(&pool, state)
                .await
                .map(|(event, state)| (Ok::<_, Infallible>(event), (pool, state)))
        },
    ));
    Sse::new(stream).into_response()
}
