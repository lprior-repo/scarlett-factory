use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::super::model::{ModelCatalog, SelectedModel};
use super::runtime::{ReserveTurnError, TurnRuntimes, event_sink, forward_turn_events, replay};
use super::{
    ApiError, RunDirectory, Scope, SessionDetail, SessionEvent, SessionStore, Ulid,
    project_session, project_sessions,
};

pub type TurnEventFuture =
    Pin<Box<dyn Future<Output = Result<SessionEvent, String>> + Send + 'static>>;
pub type TurnEventSink = Arc<dyn Fn(&'static str, Value) -> TurnEventFuture + Send + Sync>;
pub type TurnRunFuture = Pin<Box<dyn Future<Output = TurnOutcome> + Send + 'static>>;

#[derive(Clone, Debug)]
pub struct TurnRequest {
    pub scope: Scope,
    pub run_id: Ulid,
    pub session_id: Ulid,
    pub turn_id: Ulid,
    pub input: String,
    pub model: Option<String>,
    pub provider: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TurnFailure {
    pub error: String,
    pub output: Option<String>,
    pub code: &'static str,
    pub retryable: bool,
}

pub enum TurnOutcome {
    Succeeded { output: Option<String> },
    Failed(TurnFailure),
    Interrupted,
}

pub trait TurnEngine: Send + Sync {
    fn run(
        &self,
        request: TurnRequest,
        events: TurnEventSink,
        cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture;
}

#[derive(Clone)]
pub struct SessionService {
    pub store: Arc<dyn SessionStore>,
    pub runs: Arc<dyn RunDirectory>,
    pub catalog: Arc<ModelCatalog>,
    pub eligible: Arc<HashSet<String>>,
    pub runtimes: Arc<TurnRuntimes>,
    pub engine: Arc<dyn TurnEngine>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SubmitTurnRequest {
    pub input: String,
    pub turn_id: Option<Ulid>,
}

#[derive(Debug, Deserialize)]
pub struct ListParams {
    #[serde(default)]
    page: PageParams,
    #[serde(default)]
    order: ListOrder,
}

#[derive(Debug, Default, Deserialize)]
pub struct PageParams {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListOrder {
    #[default]
    UpdatedDesc,
    CreatedDesc,
}

#[derive(Debug, Default, Deserialize)]
pub struct EventParams {
    pub since_seq: Option<u32>,
    pub limit: Option<usize>,
}

impl SessionService {
    pub fn new(
        store: Arc<dyn SessionStore>,
        runs: Arc<dyn RunDirectory>,
        catalog: ModelCatalog,
        eligible: HashSet<String>,
        engine: Arc<dyn TurnEngine>,
    ) -> Self {
        Self {
            store,
            runs,
            catalog: Arc::new(catalog),
            eligible: Arc::new(eligible),
            runtimes: TurnRuntimes::new(),
            engine,
        }
    }

    pub async fn ensure_run(&self, scope: &Scope, run_id: &Ulid) -> Result<(), ApiError> {
        match self.runs.contains(scope, run_id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(ApiError::not_found("Run not found.")),
            Err(error) => Err(ApiError::store(error)),
        }
    }

    pub async fn load(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<(Ulid, super::ProjectedSession), ApiError> {
        let run_id = self
            .store
            .owner(scope, session_id)
            .await
            .map_err(ApiError::store)?
            .ok_or_else(|| ApiError::not_found("Session not found."))?;
        let events = self
            .store
            .list_from(scope, session_id, 1, usize::MAX)
            .await
            .map_err(ApiError::store)?;
        let session =
            project_session(&events).ok_or_else(|| ApiError::not_found("Session not found."))?;
        Ok((run_id, session))
    }

    pub async fn list(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        params: ListParams,
    ) -> Result<Value, ApiError> {
        self.ensure_run(scope, run_id).await?;
        let events = self
            .store
            .list_for_run(scope, run_id)
            .await
            .map_err(ApiError::store)?;
        let mut sessions = project_sessions(&events);
        match params.order {
            ListOrder::UpdatedDesc => sessions.sort_by(|left, right| {
                right
                    .updated_at
                    .cmp(&left.updated_at)
                    .then_with(|| right.created_at.cmp(&left.created_at))
                    .then_with(|| right.id.cmp(&left.id))
            }),
            ListOrder::CreatedDesc => sessions.sort_by(|left, right| {
                right
                    .created_at
                    .cmp(&left.created_at)
                    .then_with(|| right.id.cmp(&left.id))
            }),
        }
        let limit = params.page.limit.unwrap_or(20).clamp(1, 100);
        let offset = params.page.offset.unwrap_or(0).min(1_000_000);
        let has_more = sessions.len().saturating_sub(offset) > limit;
        let data = sessions
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect::<Vec<_>>();
        Ok(json!({ "data": data, "meta": { "has_more": has_more } }))
    }

    pub async fn create(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        request: CreateSessionRequest,
    ) -> Result<super::RunSessionMetadata, ApiError> {
        self.ensure_run(scope, run_id).await?;
        let SelectedModel { provider, model } = self
            .catalog
            .resolve(
                request.model.as_deref(),
                request.provider.as_deref(),
                &self.eligible,
            )
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
        let session_id = Ulid::new();
        let properties = json!({ "title": request.title, "model": model, "provider": provider });
        let event = self
            .store
            .append(
                scope,
                run_id,
                &session_id,
                "run.session.created",
                without_nulls(properties),
                jiff::Timestamp::now(),
            )
            .await
            .map_err(ApiError::store)?;
        project_session(&[event])
            .map(|session| session.record)
            .ok_or_else(|| {
                ApiError::new(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "Session event projection failed.",
                )
            })
    }

    pub async fn get(&self, scope: &Scope, session_id: &Ulid) -> Result<SessionDetail, ApiError> {
        let (_, session) = self.load(scope, session_id).await?;
        Ok(SessionDetail {
            record: session.record,
            last_seq: session.last_seq,
        })
    }

    pub async fn events(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        params: EventParams,
    ) -> Result<Value, ApiError> {
        self.load(scope, session_id).await?;
        let since = params.since_seq.unwrap_or(1).max(1);
        let limit = params.limit.unwrap_or(100).clamp(1, 1000);
        let mut data = self
            .store
            .list_from(scope, session_id, since, limit.saturating_add(1))
            .await
            .map_err(ApiError::store)?;
        let has_more = data.len() > limit;
        data.truncate(limit);
        Ok(json!({ "data": data, "meta": { "has_more": has_more } }))
    }

    pub async fn attach(
        &self,
        scope: Scope,
        session_id: Ulid,
        since_seq: Option<u32>,
    ) -> Result<axum::response::Response, ApiError> {
        self.load(&scope, &session_id).await?;
        let live = self.store.subscribe();
        let start = match since_seq {
            Some(seq) => seq.max(1),
            None => self
                .store
                .last_seq(&scope, &session_id)
                .await
                .map_err(ApiError::store)?
                .map_or(1, |seq| seq.saturating_add(1)),
        };
        let (sender, receiver) = mpsc::channel(1024);
        let store = self.store.clone();
        tokio::spawn(async move {
            let mut next = start;
            if replay(&scope, &session_id, None, &store, &sender, &mut next).await {
                super::runtime::forward_events(scope, session_id, store, live, sender, next).await;
            }
        });
        Ok(axum::response::sse::Sse::new(ReceiverStream::new(receiver))
            .keep_alive(axum::response::sse::KeepAlive::default())
            .into_response())
    }

    pub async fn submit(
        &self,
        scope: Scope,
        session_id: Ulid,
        request: SubmitTurnRequest,
    ) -> Result<axum::response::Response, Response> {
        let (run_id, session) = self
            .load(&scope, &session_id)
            .await
            .map_err(IntoResponse::into_response)?;
        let turn_id = request.turn_id.unwrap_or_default();
        let lease = self
            .runtimes
            .reserve(&scope, &session_id, turn_id.clone())
            .await
            .map_err(|error| match error {
                ReserveTurnError::Active(active) => {
                    let mut response = ApiError::with_code(
                        axum::http::StatusCode::CONFLICT,
                        "Session already has an active turn.",
                        "session_active_turn",
                    )
                    .into_response();
                    if let Ok(value) = axum::http::HeaderValue::from_str(active.as_str()) {
                        response
                            .headers_mut()
                            .insert("x-fabro-active-turn-id", value);
                    }
                    response
                }
                ReserveTurnError::Unavailable => ApiError::new(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "Turn runtime is unavailable.",
                )
                .into_response(),
            })?;
        let live = self.store.subscribe();
        let (sender, receiver) = mpsc::channel(1024);
        let sink = event_sink(
            scope.clone(),
            run_id.clone(),
            session_id.clone(),
            self.store.clone(),
        );
        for (name, properties) in [
            (
                "run.session.turn.started",
                json!({ "turn_id": turn_id, "input": request.input }),
            ),
            (
                "run.session.user_message",
                json!({ "turn_id": turn_id, "text": request.input }),
            ),
        ] {
            if let Err(error) = sink(name, properties).await {
                lease.release().await;
                return Err(
                    ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, error)
                        .into_response(),
                );
            }
        }
        let cancel = lease.cancellation();
        let replay_from = session.last_seq.saturating_add(1);
        let turn = TurnRequest {
            scope: scope.clone(),
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            input: request.input,
            model: session.record.model,
            provider: session.record.provider,
        };
        let engine = self.engine.clone();
        let terminal = event_sink(
            scope.clone(),
            run_id.clone(),
            session_id.clone(),
            self.store.clone(),
        );
        let engine_turn_id = turn_id.clone();
        tokio::spawn(async move {
            let outcome = engine.run(turn, sink, cancel.clone()).await;
            if let Some(completed) = lease.complete_with(|| async move {
                let result = match outcome {
                    super::TurnOutcome::Succeeded { output } => terminal("run.session.turn.succeeded", without_nulls(json!({ "turn_id": engine_turn_id, "output": output }))).await,
                    super::TurnOutcome::Failed(failure) => terminal("run.session.turn.failed", without_nulls(json!({ "turn_id": engine_turn_id, "error": failure.error, "output": failure.output, "code": failure.code, "retryable": failure.retryable }))).await,
                    super::TurnOutcome::Interrupted => terminal("run.session.turn.interrupted", json!({ "turn_id": engine_turn_id, "error": "Interrupted." })).await,
                };
                match result {
                    Ok(event) => Ok(event),
                    Err(error) => terminal("run.session.turn.failed", json!({ "turn_id": engine_turn_id, "error": error, "code": "agent_error", "retryable": false })).await,
                }
            }).await
            {
                let _ = completed;
            }
        });
        let store = self.store.clone();
        let stream_turn_id = turn_id.clone();
        tokio::spawn(async move {
            let mut next = replay_from;
            if replay(
                &scope,
                &session_id,
                Some(&stream_turn_id),
                &store,
                &sender,
                &mut next,
            )
            .await
            {
                forward_turn_events(scope, session_id, stream_turn_id, store, live, sender, next)
                    .await;
            }
        });
        let mut response = axum::response::sse::Sse::new(ReceiverStream::new(receiver))
            .keep_alive(axum::response::sse::KeepAlive::default())
            .into_response();
        if let Ok(value) = axum::http::HeaderValue::from_str(turn_id.as_str()) {
            response.headers_mut().insert("x-fabro-turn-id", value);
        }
        Ok(response)
    }

    pub async fn interrupt(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Result<SessionEvent, ApiError> {
        let (run_id, _) = self.load(scope, session_id).await?;
        let pending = self
            .runtimes
            .request_interrupt(scope, session_id, turn_id)
            .await
            .ok_or_else(|| {
                ApiError::new(
                    axum::http::StatusCode::CONFLICT,
                    "Turn is not active for this session.",
                )
            })?;
        let completed = pending
            .complete_with(|| async {
                self.store
                    .append(
                        scope,
                        &run_id,
                        session_id,
                        "run.session.turn.interrupted",
                        json!({ "turn_id": turn_id, "error": "Interrupted." }),
                        jiff::Timestamp::now(),
                    )
                    .await
            })
            .await
            .ok_or_else(|| {
                ApiError::new(
                    axum::http::StatusCode::CONFLICT,
                    "Turn is not active for this session.",
                )
            })?;
        completed.map_err(ApiError::store)
    }
}

fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .filter(|(_, value)| !value.is_null())
                .collect(),
        ),
        other => other,
    }
}

use axum::response::{IntoResponse, Response};
