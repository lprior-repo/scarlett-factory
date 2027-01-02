mod model;
mod probes;
pub(crate) mod store;

#[cfg(test)]
mod tests;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::units::SandboxEnvKey;
use crate::units::contract::{Family, Operation, State as OperationState};

use model as m;
use store::{InstallState, Session, StoreError};

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: Family::RunApi,
        operation: "getInstallSession",
        method: "GET",
        path: "/install/session",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "testInstallLlmCredentials",
        method: "POST",
        path: "/install/llm/test",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "putInstallLlm",
        method: "PUT",
        path: "/install/llm",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "putInstallServer",
        method: "PUT",
        path: "/install/server",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "testInstallObjectStore",
        method: "POST",
        path: "/install/object-store/test",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "putInstallObjectStore",
        method: "PUT",
        path: "/install/object-store",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "testInstallSandbox",
        method: "POST",
        path: "/install/sandbox/test",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "putInstallSandbox",
        method: "PUT",
        path: "/install/sandbox",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "testInstallGithubToken",
        method: "POST",
        path: "/install/github/token/test",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "putInstallGithubToken",
        method: "PUT",
        path: "/install/github/token",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "createInstallGithubAppManifest",
        method: "POST",
        path: "/install/github/app/manifest",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "completeInstallGithubAppRedirect",
        method: "GET",
        path: "/install/github/app/redirect",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: Family::RunApi,
        operation: "finishInstall",
        method: "POST",
        path: "/install/finish",
        slice: "FB02",
        state: OperationState::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
];

pub(crate) fn generated_bootstrap_url() -> Option<String> {
    store::generated_bootstrap_url()
}

pub(crate) fn runtime_secret_names() -> &'static [(&'static str, &'static str)] {
    &[
        ("SESSION_SECRET", "SCARLETT_SESSION_SECRET"),
        ("SCARLETT_DEV_TOKEN", "SCARLETT_DEV_TOKEN"),
        ("GITHUB_ACCESS_TOKEN", "GITHUB_ACCESS_TOKEN"),
        ("GITHUB_APP_PRIVATE_KEY", "GITHUB_APP_PRIVATE_KEY"),
        ("GITHUB_APP_CLIENT_SECRET", "GITHUB_APP_CLIENT_SECRET"),
        ("GITHUB_APP_WEBHOOK_SECRET", "GITHUB_APP_WEBHOOK_SECRET"),
        ("AWS_ACCESS_KEY_ID", "SCARLETT_AWS_ACCESS_KEY_ID"),
        ("AWS_SECRET_ACCESS_KEY", "SCARLETT_AWS_SECRET_ACCESS_KEY"),
        ("ANTHROPIC_API_KEY", "ANTHROPIC_API_KEY"),
        ("OPENAI_API_KEY", "OPENAI_API_KEY"),
        ("MOONSHOT_API_KEY", "MOONSHOT_API_KEY"),
        ("DEEPSEEK_API_KEY", "DEEPSEEK_API_KEY"),
        ("GROQ_API_KEY", "GROQ_API_KEY"),
        ("OPENROUTER_API_KEY", "OPENROUTER_API_KEY"),
        ("XAI_API_KEY", "XAI_API_KEY"),
        ("MISTRAL_API_KEY", "MISTRAL_API_KEY"),
        ("TOGETHER_API_KEY", "TOGETHER_API_KEY"),
        ("FIREWORKS_API_KEY", "FIREWORKS_API_KEY"),
        ("CEREBRAS_API_KEY", "CEREBRAS_API_KEY"),
        ("GEMINI_API_KEY", "GEMINI_API_KEY"),
    ]
}

pub(crate) fn router(
    pool: sqlx::PgPool,
    key: SandboxEnvKey,
    client: rig_reqwest::reqwest::Client,
) -> Router {
    router_with_state(InstallState::new(pool, key, client))
}

pub(crate) fn router_with_state(state: InstallState) -> Router {
    Router::new()
        .route("/install/session", get(session))
        .route("/install/llm/test", post(test_llm))
        .route("/install/llm", put(put_llm))
        .route("/install/server", put(put_server))
        .route("/install/object-store/test", post(test_object_store))
        .route("/install/object-store", put(put_object_store))
        .route("/install/sandbox/test", post(test_sandbox))
        .route("/install/sandbox", put(put_sandbox))
        .route("/install/github/token/test", post(test_github_token))
        .route("/install/github/token", put(put_github_token))
        .route("/install/github/app/manifest", post(app_manifest))
        .route("/install/github/app/redirect", get(app_redirect))
        .route("/install/finish", post(finish))
        .with_state(state)
}

fn store_error(error: StoreError) -> Response {
    match error {
        StoreError::Invalid(detail) => m::invalid(detail),
        StoreError::MissingStep(step) => m::missing_step(&step),
        StoreError::BadRequest(detail) => m::bad_request(detail),
        StoreError::Unsupported(detail) => m::bare_error(StatusCode::NOT_IMPLEMENTED, detail),
        StoreError::Unauthorized => m::unauthorized(),
        StoreError::Finished | StoreError::Closed => m::empty_not_found(),
        StoreError::Database(cause) => {
            tracing::error!(error = %cause, "install database operation failed");
            m::internal("database error".to_owned())
        }
        other => m::internal(other.to_string()),
    }
}

async fn guard(
    state: &InstallState,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Session, Response> {
    if store::closed(state).await.map_err(store_error)? {
        return Err(m::empty_not_found());
    }
    if !store::authorized(state, headers, query) {
        return Err(m::unauthorized());
    }
    store::ensure(state).await.map_err(store_error)?;
    store::load(&state.pool, &state.key)
        .await
        .map_err(store_error)?
        .ok_or_else(m::empty_not_found)
}

fn query_token(query: &m::TokenQuery) -> Option<&str> {
    query.token.as_deref()
}

async fn session(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
) -> Response {
    match guard(&state, &headers, query_token(&query)).await {
        Ok(session) => (
            StatusCode::OK,
            Json(m::session_body(
                &session.state,
                &session.secrets,
                &headers,
                &state.local_root,
            )),
        )
            .into_response(),
        Err(response) => response,
    }
}

async fn test_llm(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::LlmTestInput>,
) -> Response {
    if let Err(response) = guard(&state, &headers, query_token(&query)).await {
        return response;
    }
    if let Err(detail) = probes::validate_provider(&input.provider) {
        return m::invalid(detail);
    }
    if input.api_key.trim().is_empty() {
        return m::invalid("api_key is required");
    }
    match probes::probe_llm(&state.client, &state.upstreams, &input).await {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(detail) => m::invalid(detail),
    }
}

async fn put_llm(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::LlmInput>,
) -> Response {
    if let Err(response) = guard(&state, &headers, query_token(&query)).await {
        return response;
    }
    for provider in &input.providers {
        if let Err(detail) = probes::validate_provider(&provider.provider) {
            return m::invalid(detail);
        }
        if provider.api_key.trim().is_empty() {
            return m::invalid(format!("api_key is required for {}", provider.provider));
        }
    }
    let state_value = m::llm_state(&input.providers);
    let secrets = m::llm_secrets(&input.providers);
    match store::mutate(&state.pool, &state.key, |current, current_secrets| {
        store::object_mut(current)
            .ok_or_else(|| "install state is not an object".to_owned())?
            .insert("llm".to_owned(), state_value.clone());
        store::object_mut(current_secrets)
            .ok_or_else(|| "install secrets are not an object".to_owned())?
            .insert("llm".to_owned(), secrets.clone());
        Ok(())
    })
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => m::empty_not_found(),
        Err(error) => store_error(error),
    }
}

async fn put_server(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::ServerInput>,
) -> Response {
    if let Err(response) = guard(&state, &headers, query_token(&query)).await {
        return response;
    }
    if input.canonical_url.trim().is_empty() {
        return m::bare_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "canonical_url is required",
        );
    }
    let url = match m::validate_public_url(&input.canonical_url, "canonical_url") {
        Ok(url) => url,
        Err(detail) => return m::invalid(detail),
    };
    match store::mutate(&state.pool, &state.key, |current, _| {
        store::object_mut(current)
            .ok_or_else(|| "install state is not an object".to_owned())?
            .insert("server".to_owned(), json!({"canonical_url": url}));
        Ok(())
    })
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => m::empty_not_found(),
        Err(error) => store_error(error),
    }
}

async fn test_object_store(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::ObjectStoreInput>,
) -> Response {
    let session = match guard(&state, &headers, query_token(&query)).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let (selection, secrets) = match m::resolve_object_store(
        session.state.get("object_store"),
        session.secrets.get("object_store"),
        input,
        &state.local_root,
    ) {
        Ok(resolved) => resolved,
        Err(detail) => return m::invalid(detail),
    };
    if selection.get("provider").and_then(Value::as_str) == Some("local") {
        let root = selection
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or(state.local_root.as_ref());
        return match probes::probe_local_store(root).await {
            Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
            Err(detail) => m::invalid(detail),
        };
    }
    let bucket = selection
        .get("bucket")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let region = selection
        .get("region")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let credentials = match probes::object_store_credentials(&selection, &secrets) {
        Ok(Some(credentials)) => credentials,
        Ok(None) => return m::invalid("AWS credentials are required for S3 validation."),
        Err(detail) => return m::invalid(detail),
    };
    let endpoint = selection
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| state.upstreams.s3_endpoint.clone());
    match probes::probe_s3(&state.client, endpoint, bucket, region, &credentials).await {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(detail) => m::invalid(detail),
    }
}

async fn put_object_store(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::ObjectStoreInput>,
) -> Response {
    let session = match guard(&state, &headers, query_token(&query)).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let (selection, secrets) = match m::resolve_object_store(
        session.state.get("object_store"),
        session.secrets.get("object_store"),
        input,
        &state.local_root,
    ) {
        Ok(resolved) => resolved,
        Err(detail) => return m::invalid(detail),
    };
    match store::mutate(&state.pool, &state.key, |current, current_secrets| {
        store::object_mut(current)
            .ok_or_else(|| "install state is not an object".to_owned())?
            .insert("object_store".to_owned(), selection.clone());
        let target = store::object_mut(current_secrets)
            .ok_or_else(|| "install secrets are not an object".to_owned())?;
        if secrets.is_null() {
            target.remove("object_store");
        } else {
            target.insert("object_store".to_owned(), secrets.clone());
        }
        Ok(())
    })
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => m::empty_not_found(),
        Err(error) => store_error(error),
    }
}

async fn test_sandbox(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::SandboxInput>,
) -> Response {
    let session = match guard(&state, &headers, query_token(&query)).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let current = session.secrets.get("sandbox");
    let (selection, secrets) = match m::resolve_sandbox(current, input) {
        Ok(resolved) => resolved,
        Err(detail) => return m::invalid(detail),
    };
    if selection.get("provider").and_then(Value::as_str) == Some("docker") {
        return match probes::probe_docker().await {
            Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
            Err(detail) => m::invalid(detail),
        };
    }
    let api_key = secrets
        .get("api_key")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match probes::probe_daytona(&state.client, &state.upstreams, api_key).await {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(detail) => m::invalid(detail),
    }
}

async fn put_sandbox(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::SandboxInput>,
) -> Response {
    let session = match guard(&state, &headers, query_token(&query)).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let (selection, secrets) = match m::resolve_sandbox(session.secrets.get("sandbox"), input) {
        Ok(resolved) => resolved,
        Err(detail) => return m::invalid(detail),
    };
    match store::mutate(&state.pool, &state.key, |current, current_secrets| {
        store::object_mut(current)
            .ok_or_else(|| "install state is not an object".to_owned())?
            .insert("sandbox".to_owned(), selection.clone());
        let target = store::object_mut(current_secrets)
            .ok_or_else(|| "install secrets are not an object".to_owned())?;
        if secrets.is_null() {
            target.remove("sandbox");
        } else {
            target.insert("sandbox".to_owned(), secrets.clone());
        }
        Ok(())
    })
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => m::empty_not_found(),
        Err(error) => store_error(error),
    }
}

async fn test_github_token(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::GithubTokenTestInput>,
) -> Response {
    if let Err(response) = guard(&state, &headers, query_token(&query)).await {
        return response;
    }
    if input.token.trim().is_empty() {
        return m::invalid("token is required");
    }
    match probes::probe_github_token(&state.client, &state.upstreams, input.token.trim()).await {
        Ok(username) => (StatusCode::OK, Json(json!({"username": username}))).into_response(),
        Err(detail) => m::invalid(detail),
    }
}

async fn put_github_token(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::GithubTokenInput>,
) -> Response {
    if let Err(response) = guard(&state, &headers, query_token(&query)).await {
        return response;
    }
    if input.token.trim().is_empty() || input.username.trim().is_empty() {
        return m::bare_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "token and username are required",
        );
    }
    let selection = json!({"strategy": "token", "username": input.username});
    let secrets = json!({"token": input.token});
    match store::mutate(&state.pool, &state.key, |current, current_secrets| {
        store::object_mut(current)
            .ok_or_else(|| "install state is not an object".to_owned())?
            .insert("github".to_owned(), selection.clone());
        store::object_mut(current_secrets)
            .ok_or_else(|| "install secrets are not an object".to_owned())?
            .insert("github".to_owned(), secrets.clone());
        Ok(())
    })
    .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => m::empty_not_found(),
        Err(error) => store_error(error),
    }
}

async fn app_manifest(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
    Json(input): Json<m::AppManifestInput>,
) -> Response {
    let session = match guard(&state, &headers, query_token(&query)).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let owner = match m::owner(input.owner) {
        Ok(owner) => owner,
        Err(detail) => return m::invalid(detail),
    };
    let app_name = input.app_name.trim();
    if app_name.is_empty() {
        return m::invalid("app_name is required");
    }
    let allowed_username = input.allowed_username.trim();
    if allowed_username.is_empty() {
        return m::invalid("allowed_username is required");
    }
    let Some(server) = session.state.get("server").filter(|value| !value.is_null()) else {
        return m::missing_step("server");
    };
    let server_url = server
        .get("canonical_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let nonce = store::new_token();
    let pending = store::PendingApp {
        state_hash: store::token_hash(&nonce),
        owner: owner.clone(),
        app_name: app_name.to_owned(),
        allowed_username: allowed_username.to_owned(),
        expires_at: store::now_seconds() + 600,
        state: nonce.clone(),
    };
    if let Err(error) = store::save_pending(&state.pool, &pending).await {
        return store_error(error);
    }
    (
        StatusCode::OK,
        Json(json!({
            "manifest": m::app_manifest(app_name, server_url),
            "github_form_action": m::owner_form_action(&owner),
            "state": nonce,
        })),
    )
        .into_response()
}

fn redirect_error(code: &str) -> Response {
    m::redirect(format!("/install/github?error={code}"))
}

async fn app_redirect(
    State(state): State<InstallState>,
    Query(query): Query<m::RedirectQuery>,
) -> Response {
    match store::closed(&state).await {
        Ok(true) => return m::empty_not_found(),
        Ok(false) => {}
        Err(error) => return store_error(error),
    }
    let Some(nonce) = query
        .state
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    else {
        return redirect_error("missing-install-github-app-state");
    };
    let Some(code) = query
        .code
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    else {
        return redirect_error("missing-install-github-app-code");
    };
    let session = match store::load(&state.pool, &state.key).await {
        Ok(Some(session)) => session,
        Ok(None) => return redirect_error("invalid-install-github-app-state"),
        Err(error) => return store_error(error),
    };
    let Some(pending) = session.pending else {
        return redirect_error("missing-install-github-app-state");
    };
    if pending.expires_at <= store::now_seconds() {
        return redirect_error("expired-install-github-app-state");
    }
    if !crate::units::contract::principal::tokens_equal(
        &store::token_hash(&nonce),
        &pending.state_hash,
    ) {
        return redirect_error("invalid-install-github-app-state");
    }
    let conversion = match probes::exchange_app_code(&state.client, &state.upstreams, &code).await {
        Ok(conversion) => conversion,
        Err(_) => return redirect_error("github-app-manifest-conversion-failed"),
    };
    let selection = json!({
        "strategy": "app",
        "owner": pending.owner,
        "app_name": pending.app_name,
        "slug": conversion.slug,
        "allowed_username": pending.allowed_username,
    });
    let secrets = json!({
        "app_id": conversion.id,
        "client_id": conversion.client_id,
        "client_secret": conversion.client_secret,
        "webhook_secret": conversion.webhook_secret,
        "pem": conversion.pem,
    });
    match store::complete_app(
        &state.pool,
        &state.key,
        &pending.state_hash,
        &selection,
        &secrets,
    )
    .await
    {
        Ok(store::CompleteApp::Completed) => {
            m::redirect(format!("/install/github/done?token={}", state.token))
        }
        Ok(store::CompleteApp::Invalid) => redirect_error("invalid-install-github-app-state"),
        Ok(store::CompleteApp::Expired) => redirect_error("expired-install-github-app-state"),
        Err(error) => store_error(error),
    }
}

async fn finish(
    State(state): State<InstallState>,
    headers: HeaderMap,
    Query(query): Query<m::TokenQuery>,
) -> Response {
    let candidate = match store::authorized_token(&state, &headers, query_token(&query)) {
        Some(candidate) => candidate.to_owned(),
        None => return m::unauthorized(),
    };
    match store::closed(&state).await {
        Ok(true) => return m::empty_not_found(),
        Ok(false) => {}
        Err(error) => return store_error(error),
    }
    if let Err(error) = store::ensure(&state).await {
        return store_error(error);
    }
    let outcome = match store::finish(&state, &candidate).await {
        Ok(outcome) => outcome,
        Err(error) => return store_error(error),
    };
    crate::install_runtime::request_restart();
    let mut body = json!({
        "status": "completing",
        "restart_url": outcome.restart_url,
    });
    if let Some(dev_token) = outcome.dev_token {
        body.as_object_mut()
            .map(|target| target.insert("dev_token".to_owned(), Value::String(dev_token)));
    }
    (StatusCode::ACCEPTED, Json(body)).into_response()
}
