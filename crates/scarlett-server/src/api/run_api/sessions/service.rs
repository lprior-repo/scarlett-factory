use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::super::model::{ModelCatalog, SelectedModel};

#[async_trait::async_trait]
pub trait ModelDirectory: Send + Sync {
    async fn resolve(&self, scope: &Scope) -> Result<(ModelCatalog, HashSet<String>), ApiError>;
}

#[derive(Clone)]
pub struct StaticModels {
    catalog: ModelCatalog,
    eligible: HashSet<String>,
}

impl StaticModels {
    pub fn new(catalog: ModelCatalog, eligible: HashSet<String>) -> Self {
        Self { catalog, eligible }
    }
}

#[async_trait::async_trait]
impl ModelDirectory for StaticModels {
    async fn resolve(&self, _scope: &Scope) -> Result<(ModelCatalog, HashSet<String>), ApiError> {
        Ok((self.catalog.clone(), self.eligible.clone()))
    }
}
use super::runtime::{
    ReserveTurnError, StartTurnWriterError, TurnRuntimes, TurnWriter, forward_turn_events, replay,
    writer_sink,
};
use super::{
    ApiError, RunDirectory, Scope, SessionDetail, SessionEvent, SessionStore, Ulid,
    project_session, project_sessions,
};

pub type TurnEventFuture =
    Pin<Box<dyn Future<Output = Result<SessionEvent, String>> + Send + 'static>>;
pub type TurnEventSink =
    Arc<dyn Fn(&'static str, Value, Option<u64>) -> TurnEventFuture + Send + Sync>;
pub type TurnRunFuture = Pin<Box<dyn Future<Output = TurnOutcome> + Send + 'static>>;

#[derive(Clone)]
pub struct ControllerRequest {
    pub store: Arc<dyn SessionStore>,
    pub scope: Scope,
    pub session_id: Ulid,
    pub turn_id: Ulid,
    pub commands: super::TurnCommandSender,
}

#[derive(Clone)]
pub struct TurnRequest {
    pub scope: Scope,
    pub run_id: Ulid,
    pub session_id: Ulid,
    pub turn_id: Ulid,
    pub input: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub controller: Option<ControllerRequest>,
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
    pub models: Arc<dyn ModelDirectory>,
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
    #[serde(rename = "page[limit]", default = "default_page_limit")]
    limit: usize,
    #[serde(rename = "page[offset]", default)]
    offset: usize,
    #[serde(default)]
    order: ListOrder,
}

fn default_page_limit() -> usize {
    20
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
            models: Arc::new(StaticModels::new(catalog, eligible)),
            runtimes: TurnRuntimes::new(),
            engine,
        }
    }

    pub fn with_models(mut self, models: Arc<dyn ModelDirectory>) -> Self {
        self.models = models;
        self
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
        let limit = params.limit.clamp(1, 100);
        let offset = params.offset.min(1_000_000);
        let mut data = sessions
            .into_iter()
            .skip(offset)
            .take(limit.saturating_add(1))
            .collect::<Vec<_>>();
        let has_more = data.len() > limit;
        data.truncate(limit);
        Ok(json!({ "data": data, "meta": { "has_more": has_more } }))
    }

    pub async fn create(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        request: CreateSessionRequest,
    ) -> Result<super::RunSessionMetadata, ApiError> {
        self.ensure_run(scope, run_id).await?;
        let (catalog, eligible) = self.models.resolve(scope).await?;
        let SelectedModel { provider, model } = catalog
            .resolve(
                request.model.as_deref(),
                request.provider.as_deref(),
                &eligible,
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
        crate::queue_workers::QUEUE.track("session event forwarding", async move {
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
        let writer = match TurnWriter::start(
            scope.clone(),
            run_id.clone(),
            session_id.clone(),
            turn_id.clone(),
            self.store.clone(),
            self.runtimes.clone(),
        )
        .await
        {
            Ok(writer) => Arc::new(writer),
            Err(error) => return Err(reserve_error(error)),
        };
        let live = self.store.subscribe();
        let (sender, receiver) = mpsc::channel(1024);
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
            if let Err(error) = writer.send(name, properties).await {
                let _ = writer
                    .terminate(
                        "run.session.turn.failed",
                        json!({ "turn_id": turn_id, "error": error, "code": "agent_error", "retryable": false }),
                    )
                    .await;
                return Err(
                    ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, error)
                        .into_response(),
                );
            }
        }
        let replay_from = session.last_seq.saturating_add(1);
        let controller = ControllerRequest {
            store: self.store.clone(),
            scope: scope.clone(),
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            commands: writer.sender(),
        };
        let turn = TurnRequest {
            scope: scope.clone(),
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            input: request.input,
            model: session.record.model,
            provider: session.record.provider,
            controller: Some(controller),
        };
        let cancel = writer.cancellation();
        let engine = self.engine.clone();
        let engine_writer = writer.clone();
        let engine_turn_id = turn_id.clone();
        crate::queue_workers::QUEUE.track("session engine", async move {
            let sink = writer_sink(engine_writer.sender());
            let run = async move { engine.run(turn, sink, cancel).await };
            let outcome = match futures_util::future::FutureExt::catch_unwind(
                std::panic::AssertUnwindSafe(run),
            )
            .await
            {
                Ok(outcome) => outcome,
                Err(_) => super::TurnOutcome::Failed(TurnFailure {
                    error: "Turn engine panicked.".to_owned(),
                    output: None,
                    code: "agent_error",
                    retryable: false,
                }),
            };
            let result = match outcome {
                super::TurnOutcome::Succeeded { output } => engine_writer.terminate("run.session.turn.succeeded", without_nulls(json!({ "turn_id": engine_turn_id, "output": output }))).await,
                super::TurnOutcome::Failed(failure) => engine_writer.terminate("run.session.turn.failed", without_nulls(json!({ "turn_id": engine_turn_id, "error": failure.error, "output": failure.output, "code": failure.code, "retryable": failure.retryable }))).await,
                super::TurnOutcome::Interrupted => engine_writer.terminate("run.session.turn.interrupted", json!({ "turn_id": engine_turn_id, "error": "Interrupted." })).await,
            };
            if let Err(error) = result {
                tracing::error!(%error, "turn terminal event was rejected");
            }
        });
        let store = self.store.clone();
        let stream_turn_id = turn_id.clone();
        crate::queue_workers::QUEUE.track("session event forwarding", async move {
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
            response.headers_mut().insert("x-scarlett-turn-id", value);
        }
        Ok(response)
    }

    pub async fn interrupt(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Result<SessionEvent, ApiError> {
        self.load(scope, session_id).await?;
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
        pending.request(turn_id).await.map_err(|error| match error {
            super::runtime::InterruptError::Inactive => ApiError::new(
                axum::http::StatusCode::CONFLICT,
                "Turn is not active for this session.",
            ),
            super::runtime::InterruptError::Persistence(message) => {
                ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, message)
            }
        })
    }
}

fn reserve_error(error: StartTurnWriterError) -> Response {
    match error {
        StartTurnWriterError::Reserve(ReserveTurnError::Active(active)) => {
            let mut response = ApiError::with_code(
                axum::http::StatusCode::CONFLICT,
                "Session already has an active turn.",
                "session_active_turn",
            )
            .into_response();
            if let Ok(value) = axum::http::HeaderValue::from_str(active.as_str()) {
                response
                    .headers_mut()
                    .insert("x-scarlett-active-turn-id", value);
            }
            response
        }
        StartTurnWriterError::Reserve(ReserveTurnError::Unavailable) => ApiError::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "Turn runtime is unavailable.",
        )
        .into_response(),
        StartTurnWriterError::Store(error) => ApiError::store(error).into_response(),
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
