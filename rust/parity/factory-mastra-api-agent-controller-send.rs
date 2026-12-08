//! The agent controller's live session seam: a session the controller creates is registered in the
//! process's live registry, and a message to it runs a turn through the production harness runtime.

use std::sync::Arc;

use dev::session_runtime::model_resolution::ModelCredentials;
use dev::session_runtime::{
    LiveSession, PgThreadMetadata, SessionError, SessionRegistry, SessionSpec, StartupPrompt,
    harness_runtime, send_message,
};
use factory_live_sessions::live_runs::LiveRunRegistry;
use factory_live_sessions::session_conversation::ThreadMetadataStore;
use factory_live_sessions::session_sandbox_start::HostError;
use factory_turn::models_dev;
use factory_turn::ports::CredentialScope;
use factory_turn::provider_resolution::ResolvedCredential;
use mastra_harness::messages::UserTurn;
use mastra_harness::request::{Model, Wire};
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::runtime::Handle;

/// Registers the session a successful controller create answered with (`sessionId`, `resourceId`,
/// `threadId`), owned by controller `owner_id` within org `org_id`, in the live registry.
pub(crate) fn register_created_response(
    sessions: &SessionRegistry,
    owner_id: &str,
    org_id: &str,
    response: &Value,
    resource_explicit: bool,
) -> Result<(), SessionError> {
    let text = |key: &str| response.get(key).and_then(Value::as_str).unwrap_or_default();
    let thread_id = Some(text("threadId")).filter(|thread| !thread.is_empty());
    sessions
        .create_session(SessionSpec {
            id: text("sessionId").to_owned(),
            owner_id: owner_id.to_owned(),
            resource_id: text("resourceId").to_owned(),
            resource_explicit,
            org_id: Some(org_id.to_owned()).filter(|org| !org.is_empty()),
            thread_id: thread_id.map(str::to_owned),
            project_id: None,
            initial_state: Map::new(),
            repo: None,
        })
        .map(|_| ())
}

/// The model a session's turns call: the build model of the builtin `openai` mode pack, the same
/// one a new thread's metadata records (`currentModelId`).
pub(crate) fn session_model_id() -> Option<String> {
    let (_, pack) = mastra_settings::packs::get_builtin_mode_pack("openai")?;
    Some(pack.models.get("build")?.as_str()?.to_owned())
}

/// The authenticated principal a turn's credential is resolved for. Taken from the caller's
/// session, never from the request body.
pub(crate) struct TurnPrincipal {
    pub org_id: String,
    pub user_id: String,
    pub scope: CredentialScope,
}

/// The thread store the send path writes through. `PgThreadMetadata` blocks on its runtime handle,
/// so each call runs in place on the multi-thread runtime's worker, as `mastra-pg` does.
struct InPlaceThreads(PgThreadMetadata);

impl ThreadMetadataStore for InPlaceThreads {
    fn metadata(&self, thread_id: &str) -> Result<Map<String, Value>, HostError> {
        tokio::task::block_in_place(|| self.0.metadata(thread_id))
    }

    fn set_metadata(&self, thread_id: &str, key: &str, value: Value) -> Result<(), HostError> {
        tokio::task::block_in_place(|| self.0.set_metadata(thread_id, key, value))
    }
}

/// Runs `turn` as one turn on `session` in the background; the caller has already acknowledged
/// the request, as the original's `ackBackgroundSessionWork` does.
pub(crate) fn dispatch_message(
    session: Arc<LiveSession>,
    runs: Arc<LiveRunRegistry>,
    credentials: Arc<ModelCredentials>,
    pool: PgPool,
    principal: TurnPrincipal,
    model_id: String,
    turn: UserTurn,
) {
    let threads = InPlaceThreads(PgThreadMetadata {
        pool,
        handle: Handle::current(),
    });
    tokio::spawn(async move {
        if let Err(error) = run_message(
            &session,
            &runs,
            &credentials,
            &threads,
            &principal,
            &model_id,
            &turn,
        )
        .await
        {
            eprintln!("agent controller sendMessage failed: {error}");
        }
    });
}

async fn run_message(
    session: &LiveSession,
    runs: &Arc<LiveRunRegistry>,
    credentials: &ModelCredentials,
    threads: &InPlaceThreads,
    principal: &TurnPrincipal,
    model_id: &str,
    turn: &UserTurn,
) -> Result<(), String> {
    let (provider, model) = model_id
        .split_once('/')
        .ok_or_else(|| format!("model id {model_id:?} has no provider"))?;
    let resolved = credentials
        .resolve(
            &principal.org_id,
            &principal.user_id,
            principal.scope,
            model_id,
        )
        .await
        .map_err(|error| error.to_string())?;
    let api_key = match resolved.credential {
        ResolvedCredential::ApiKey(key) => key,
        ResolvedCredential::Deployment => models_dev::api_key(provider).ok_or_else(|| {
            format!("no deployment API key configured for provider {provider:?}")
        })?,
    };
    let base_url = models_dev::model_base_url(provider, model)
        .ok_or_else(|| format!("no base URL for provider {provider:?}"))?;
    let wire = if models_dev::uses_responses(provider, model) {
        Wire::Responses
    } else {
        Wire::Anthropic
    };
    let runtime = harness_runtime(
        Model::new(model, provider, wire),
        base_url,
        api_key,
        runs.clone(),
    )
    .map_err(|error| error.to_string())?;
    send_message(
        session,
        runs,
        &runtime,
        threads,
        &StartupPrompt::default(),
        turn,
    )
    .await
    .map(|_| ())
    .map_err(|error| error.to_string())
}
