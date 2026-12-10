use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use factory_rig::RigChatProvider;
use factory_sandbox::AllowedRoots;
use factory_turn::FactoryError;
use factory_turn::approval_park::ParkingApprovalGate;
use factory_turn::controller_turn::{Clock, IdSource, TurnConfig, TurnDeps, send_streaming};
use factory_turn::sandbox_tool_runner::{RUN_CARGO_TEST, SandboxToolRunner};
use factory_turn::thread_history::ThreadHistory;
use factory_turn_pg::{PgTurnRowSink, TurnStoreScope, load_thread_history};
use mastra_pg::controller_turn_messages::TurnScope;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::runtime::Handle;

use super::lifecycle::{CreateError, Registry};
use super::stream;
use super::{ProjectReads, controller_not_found, native_json, session_not_started};
use crate::units::hono_decode_component;

const LOCAL: &str = "local";
const DEFAULT_MODEL: &str = "loopback-replay";
const MAX_STEPS: usize = 12;

pub struct TurnRuntime {
    pool: PgPool,
    provider_url: String,
    api_key: String,
    model: String,
    instructions: String,
    sandbox: Option<AllowedRoots>,
}

impl TurnRuntime {
    pub fn from_env(pool: PgPool) -> Self {
        let provider_url = std::env::var("SCARLETT_TURN_PROVIDER_URL")
            .map(|url| url.trim().trim_end_matches('/').to_owned())
            .unwrap_or_default();
        let api_key = std::env::var("SCARLETT_TURN_PROVIDER_KEY")
            .unwrap_or_else(|_| "synthetic-fixture-key".to_owned());
        let model =
            std::env::var("SCARLETT_TURN_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned());
        let instructions = std::env::var("SCARLETT_TURN_INSTRUCTIONS").unwrap_or_default();
        let sandbox = match (
            std::env::var("SCARLETT_SANDBOX_WORKTREE"),
            std::env::var("SCARLETT_SANDBOX_TEMP"),
        ) {
            (Ok(worktree), Ok(temp)) if !worktree.is_empty() && !temp.is_empty() => {
                Some(AllowedRoots {
                    worktree: PathBuf::from(worktree),
                    temp: PathBuf::from(temp),
                })
            }
            _ => None,
        };
        Self {
            pool,
            provider_url,
            api_key,
            model,
            instructions,
            sandbox,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        !self.provider_url.is_empty()
    }

    fn tools(&self) -> Vec<Value> {
        if self.sandbox.is_none() {
            return Vec::new();
        }
        vec![json!({
            "type": "function",
            "function": {
                "name": RUN_CARGO_TEST,
                "description": "Run one package's Cargo tests inside the locked sandbox.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "package": {"type": "string"},
                        "filter": {"type": "string"}
                    },
                    "required": ["package"]
                }
            }
        })]
    }
}

pub(super) async fn handle_message(
    runtime: &TurnRuntime,
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    if !runtime.enabled() {
        return native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&hono_decode_component(session)),
            headers,
        );
    }
    let session_id = hono_decode_component(session).into_owned();
    let Some(text) = body
        .and_then(|body| body.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "message", "message": "Required"}]
            }),
            headers,
        );
    };
    let hub = match registry.session_hub(storage, &session_id).await {
        Ok(Some(hub)) => hub,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "controller turn storage failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error starting controller turn"}),
                headers,
            );
        }
    };
    let events = match registry.open_stream(storage, &session_id).await {
        Ok(Some(events)) => events,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "controller turn stream failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error starting controller turn"}),
                headers,
            );
        }
    };
    let thread = registry
        .thread_for(&session_id)
        .await
        .unwrap_or_else(|| session_id.clone());
    let resource = registry
        .resource_for(&session_id)
        .await
        .unwrap_or_else(|| LOCAL.to_owned());
    let history = match load_thread_history(
        &runtime.pool,
        TurnScope {
            thread_id: &thread,
            resource_id: &resource,
        },
    )
    .await
    {
        Ok(history) => history,
        Err(error) => {
            tracing::error!(%error, "controller turn history failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error loading controller thread"}),
                headers,
            );
        }
    };
    let run_id = uuid::Uuid::new_v4().to_string();
    let config = TurnConfig {
        model: runtime.model.clone(),
        provider: "openai".to_owned(),
        instructions: runtime.instructions.clone(),
        thread_id: thread.clone(),
        resource_id: resource.clone(),
        tools: runtime.tools(),
        max_steps: MAX_STEPS,
        yolo: false,
    };
    let provider_url = runtime.provider_url.clone();
    let api_key = runtime.api_key.clone();
    let sandbox = runtime.sandbox.clone();
    let pool = runtime.pool.clone();
    let handle = Handle::current();
    let turn_session = session_id.clone();
    let turn_run = run_id.clone();
    let text = text.to_owned();
    let spawned = std::thread::Builder::new()
        .name(format!("controller-turn-{turn_run}"))
        .spawn(move || {
            let mut emit = |event: Value| stream::publish_model_events(&events, [event]);
            let outcome = run_turn(
                &config,
                &text,
                &provider_url,
                &api_key,
                sandbox,
                &pool,
                handle,
                hub,
                history,
                &turn_run,
                &mut emit,
            );
            if let Err(error) = outcome {
                tracing::error!(%error, session = %turn_session, run = %turn_run, "controller turn failed");
                emit(json!({"type": "error", "error": error.to_string()}));
                emit(json!({"type": "agent_end", "reason": "error"}));
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "controller turn thread failed");
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "error starting controller turn"}),
            headers,
        );
    }
    native_json(StatusCode::OK, json!({"ok": true}), headers)
}

#[allow(clippy::too_many_arguments)]
fn run_turn(
    config: &TurnConfig,
    text: &str,
    provider_url: &str,
    api_key: &str,
    sandbox: Option<AllowedRoots>,
    pool: &PgPool,
    handle: Handle,
    hub: Arc<factory_turn::approval_park::ApprovalHub>,
    history: impl ThreadHistory,
    run_id: &str,
    emit: &mut dyn FnMut(Value),
) -> Result<(), FactoryError> {
    let provider = RigChatProvider::new(provider_url, api_key)?;
    let mut tools = sandbox
        .map(SandboxToolRunner::new)
        .transpose()?
        .map_or_else(
            || Box::new(NoTools) as Box<dyn factory_turn::controller_turn::ToolRunner>,
            |runner| Box::new(runner) as Box<dyn factory_turn::controller_turn::ToolRunner>,
        );
    let mut ids = UuidIds;
    let clock = WallClock;
    let mut approval = ParkingApprovalGate::new(hub, &config.thread_id, run_id);
    let mut sink = PgTurnRowSink::new(
        handle,
        pool.clone(),
        TurnStoreScope::new(&config.thread_id, &config.resource_id),
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let deps = TurnDeps {
        provider: &provider,
        ids: &mut ids,
        clock: &clock,
        tools: tools.as_mut(),
        approval: &mut approval,
        cancel,
        history: &history,
        sink: &mut sink,
    };
    send_streaming(config, text, deps, emit)?;
    Ok(())
}

struct UuidIds;

impl IdSource for UuidIds {
    fn next_id(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

struct WallClock;

impl Clock for WallClock {
    fn now(&self) -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }
}

struct NoTools;

impl factory_turn::controller_turn::ToolRunner for NoTools {
    fn run(&mut self, name: &str, _args: &Value) -> Result<Value, FactoryError> {
        Err(FactoryError::new(format!(
            "no tool runner is configured for {name}"
        )))
    }
}
