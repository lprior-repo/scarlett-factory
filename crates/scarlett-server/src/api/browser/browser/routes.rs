use super::super::{
    ProjectReads,
    contract::{
        ApiPrincipal, ProjectScope,
        agent_api::stored_scope::StoredScope,
        principal::{CredentialStore, ResolveInput, has_explicit_credential_headers},
    },
    native_json, route_registry_api,
};
use super::{AGENT, BrowserScope, Runtime, viewer};
use axum::{
    body::to_bytes,
    extract::{FromRequestParts, Path, Request, ws::WebSocketUpgrade},
    http::{HeaderMap, Method, StatusCode, Uri, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};

fn query(uri: &Uri, key: &str) -> Option<String> {
    url::form_urlencoded::parse(uri.query()?.as_bytes())
        .find(|(field, _)| field == key)
        .map(|(_, v)| v.into_owned())
}
async fn scope(
    request: Request,
    agent: &str,
    with_body: bool,
) -> Result<(BrowserScope, axum::http::request::Parts), Response> {
    let auth = match StoredScope::require(request.extensions(), request.headers()) {
        Ok(auth) => auth,
        Err(response) => return Err(*response),
    };
    if agent != AGENT && request.extensions().get::<Arc<Runtime>>().is_some() {
        let Some(storage) = request.extensions().get::<ProjectReads>() else {
            return Err(route_registry_api::not_found(request.headers()));
        };
        if !published_browser(&storage.pool, &auth, agent).await
            .map_err(|_| authorization_failed(request.headers()))?
        {
            return Err(native_json(StatusCode::NOT_FOUND, json!({"error":"No browser session for this agent"}), request.headers()));
        }
    }
    let mut thread = query(request.uri(), "threadId");
    let (parts, body) = request.into_parts();
    if with_body {
        let Ok(bytes) = to_bytes(body, 4096).await else {
            return Err(native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                &parts.headers,
            ));
        };
        if thread.as_deref().is_none_or(str::is_empty)
            && let Ok(body) = serde_json::from_slice::<Value>(&bytes)
            && let Some(id) = body["threadId"].as_str()
        {
            thread = Some(id.into());
        }
    }
    Ok((BrowserScope::new(&auth, agent, thread.as_deref()), parts))
}
pub(in crate::units) async fn session(Path(agent): Path<String>, request: Request) -> Response {
    let (key, parts) = match scope(request, &agent, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let runtime = parts.extensions.get::<Arc<Runtime>>();
    let active = match runtime {
        Some(rt) if key.thread_id.is_some() => {
            rt.lookup(&rt.session_key(key)).await.is_some()
        }
        _ => false,
    };
    native_json(
        StatusCode::OK,
        json!({"hasSession":active,"screencastAvailable":runtime.is_some()}),
        &parts.headers,
    )
}
pub(in crate::units) async fn ticket(Path(agent): Path<String>, request: Request) -> Response {
    let (key, parts) = match scope(request, &agent, true).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(rt) = parts.extensions.get::<Arc<Runtime>>() else {
        return route_registry_api::not_found(&parts.headers);
    };
    let key = rt.session_key(key);
    let credential_id = parts.extensions.get::<ApiPrincipal>().and_then(ApiPrincipal::credential_id);
    let result = rt.tickets.lock().await.issue(key, credential_id, Instant::now());
    match result {
        Ok(body) => native_json(StatusCode::OK, body, &parts.headers),
        Err((status, message)) => native_json(status, json!({"error":message}), &parts.headers),
    }
}
pub(in crate::units) async fn close(Path(agent): Path<String>, request: Request) -> Response {
    let (key, parts) = match scope(request, &agent, true).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(rt) = parts.extensions.get::<Arc<Runtime>>() else {
        return route_registry_api::not_found(&parts.headers);
    };
    match rt.close(&rt.session_key(key)).await {
        Ok(true) => native_json(StatusCode::OK, json!({"success":true}), &parts.headers),
        Ok(false) => route_registry_api::not_found(&parts.headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Failed to close browser"}),
            &parts.headers,
        ),
    }
}
async fn published_browser(pool: &sqlx::PgPool, scope: &StoredScope, agent: &str) -> Result<bool, sqlx::Error> {
    Ok(crate::units::stored_agents::published_agent_in(pool, Some(scope), agent)
        .await?
        .is_some_and(|record| super::enabled(&record["browser"])))
}

fn authorization_failed(headers: &HeaderMap) -> Response {
    native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Browser authorization failed"}), headers)
}

pub(in crate::units) fn ticketed_stream(request: &Request) -> bool {
    request.method() == Method::GET
        && crate::units::contract::path_matches("/browser/{agent_id}/stream", request.uri().path())
        && query(request.uri(), "ticket").is_some()
}

pub(in crate::units) async fn stream_scope(mut request: Request, next: Next) -> Response {
    if !crate::units::run_api::terminal::origin_allowed(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if query(request.uri(), "ticket").is_some() {
        return next.run(request).await;
    }
    if let Some(scope) = StoredScope::from_verified(request.extensions()) {
        request.extensions_mut().insert(scope);
    } else {
        request.extensions_mut().remove::<StoredScope>();
    }
    StoredScope::resolve(request, next).await
}

async fn ticket_scope(rt: &Runtime, parts: &Parts, agent: &str, ticket: &str) -> Result<BrowserScope, Response> {
    let not_found = || route_registry_api::not_found(&parts.headers);
    let thread = query(&parts.uri, "threadId");
    let (key, credential_id) = rt.tickets.lock().await
        .lookup(ticket, agent, thread.as_deref(), rt.shared, Instant::now())
        .ok_or_else(not_found)?;
    let Some(storage) = parts.extensions.get::<ProjectReads>() else {
        return Err(not_found());
    };
    let now = jiff::Timestamp::now();
    let auth_error = |error: crate::units::contract::ApiError| {
        if error.status().is_server_error() { authorization_failed(&parts.headers) } else { not_found() }
    };
    if has_explicit_credential_headers(&parts.headers) {
        let caller = ApiPrincipal::resolve_input(&storage.pool, ResolveInput::extract_view(parts.into()), now)
            .await.map_err(auth_error)?;
        if caller.org_id() != key.org_id || caller.user_id() != key.user_id
            || caller.credential_id() != credential_id || !caller.allows_project(key.project_id)
        {
            return Err(not_found());
        }
    }
    let issuer = match credential_id {
        Some(id) => CredentialStore::new(storage.pool.clone()).reauthorize(id, now).await.map_err(auth_error)?,
        None if crate::connection_metadata::local_operator(parts)
            && crate::units::request_gate::local_request(parts)
            && !crate::units::auth::sign_in_configured(&parts.extensions) => ApiPrincipal::local(Vec::new(), None),
        None => return Err(not_found()),
    };
    if issuer.org_id() != key.org_id || issuer.user_id() != key.user_id {
        return Err(not_found());
    }
    let project = key.project_id.to_string();
    ProjectScope::resolve(&storage.pool, &issuer, Some(&project)).await.map_err(auth_error)?;
    if agent != AGENT {
        let scoped = StoredScope::new(key.org_id.as_str(), key.project_id, key.user_id.as_str());
        if !published_browser(&storage.pool, &scoped, agent).await
            .map_err(|_| authorization_failed(&parts.headers))?
        {
            return Err(not_found());
        }
    }
    Ok(key)
}

pub(in crate::units) async fn stream(Path(agent): Path<String>, request: Request) -> Response {
    let ticket = query(request.uri(), "ticket");
    let Some(rt) = request.extensions().get::<Arc<Runtime>>().cloned() else {
        return route_registry_api::not_found(request.headers());
    };
    let (key, mut parts) = if let Some(ticket) = ticket.as_deref() {
        let (parts, _) = request.into_parts();
        let key = match ticket_scope(&rt, &parts, &agent, ticket).await {
            Ok(key) => key,
            Err(response) => return response,
        };
        (key, parts)
    } else {
        let (key, parts) = match scope(request, &agent, false).await {
            Ok(v) => v,
            Err(r) => return r,
        };
        let key = rt.session_key(key);
        if rt.lookup(&key).await.is_none() {
            return route_registry_api::not_found(&parts.headers);
        }
        (key, parts)
    };
    let Ok(permit) = rt.viewers.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(error) => return error.into_response(),
    };
    if let Some(ticket) = ticket
        && !rt.tickets.lock().await.consume(&ticket, Instant::now())
    {
        return route_registry_api::not_found(&parts.headers);
    }
    upgrade
        .protocols(["scarlett.v1"])
        .max_frame_size(4096)
        .max_message_size(4096)
        .on_upgrade(move |ws| async move {
            let _permit = permit;
            viewer::serve(ws, rt, key).await;
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Method};
    use std::error::Error;
    use uuid::Uuid;

    const THREAD: &str = "mounted-thread";
    type TestResult = Result<(), Box<dyn Error>>;

    fn auth(org: &str, project: Uuid, user: &str) -> StoredScope {
        StoredScope::new(org, project, user)
    }

    fn request(
        runtime: &Arc<Runtime>,
        auth: &StoredScope,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Result<Request, Box<dyn Error>> {
        let body = body.map_or_else(String::new, |value| value.to_string());
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(uri)
            .body(Body::from(body))?;
        request.extensions_mut().insert(auth.clone());
        request.extensions_mut().insert(runtime.clone());
        Ok(request)
    }

    fn key(runtime: &Runtime, auth: &StoredScope) -> BrowserScope {
        runtime.session_key(BrowserScope::new(auth, AGENT, Some(THREAD)))
    }

    async fn body(response: Response) -> Result<Value, Box<dyn Error>> {
        let bytes = to_bytes(response.into_body(), 4096).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn runtime() -> Result<Arc<Runtime>, Box<dyn Error>> {
        Runtime::configured(&json!({"enabled":true,"headless":true}))
            .ok_or("enabled browser runtime was not configured".into())
    }

    #[tokio::test]
    async fn sessions_and_close_are_isolated_by_organization_and_project() -> TestResult {
        let runtime = runtime().await?;
        let project_a = Uuid::new_v4();
        let owner = auth("org-a", project_a, "user-a");
        let other_project = auth("org-a", Uuid::new_v4(), "user-b");
        let other_org = auth("org-c", project_a, "user-c");
        let missing = auth("org-a", Uuid::new_v4(), "user-d");
        runtime.insert_test_session(&owner, Some(THREAD)).await?;

        for (scope, expected) in [
            (&owner, true),
            (&other_project, false),
            (&other_org, false),
            (&missing, false),
        ] {
            let response = session(
                Path(AGENT.into()),
                request(
                    &runtime,
                    scope,
                    Method::GET,
                    "/api/agents/code-agent/browser/session?threadId=mounted-thread",
                    None,
                )?,
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(body(response).await?["hasSession"], expected);
        }

        for scope in [&other_project, &other_org, &missing] {
            let response = close(
                Path(AGENT.into()),
                request(
                    &runtime,
                    scope,
                    Method::POST,
                    "/api/agents/code-agent/browser/close",
                    Some(json!({"threadId":THREAD})),
                )?,
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        let response = session(
            Path(AGENT.into()),
            request(
                &runtime,
                &owner,
                Method::GET,
                "/api/agents/code-agent/browser/session?threadId=mounted-thread",
                None,
            )?,
        )
        .await;
        assert_eq!(body(response).await?["hasSession"], true);

        let response = close(
            Path(AGENT.into()),
            request(
                &runtime,
                &owner,
                Method::POST,
                "/api/agents/code-agent/browser/close",
                Some(json!({"threadId":THREAD})),
            )?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body(response).await?, json!({"success":true}));
        let response = close(
            Path(AGENT.into()),
            request(
                &runtime,
                &owner,
                Method::POST,
                "/api/agents/code-agent/browser/close",
                Some(json!({"threadId":THREAD})),
            )?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn unticketed_streams_cannot_cross_organization_or_project() -> TestResult {
        let runtime = runtime().await?;
        let project_a = Uuid::new_v4();
        let owner = auth("org-a", project_a, "user-a");
        let other_project = auth("org-a", Uuid::new_v4(), "user-b");
        let other_org = auth("org-c", project_a, "user-c");
        let missing = auth("org-a", Uuid::new_v4(), "user-d");
        runtime.insert_test_session(&owner, Some(THREAD)).await?;

        for scope in [&other_project, &other_org, &missing] {
            let response = stream(
                Path(AGENT.into()),
                request(
                    &runtime,
                    scope,
                    Method::GET,
                    "/browser/code-agent/stream?threadId=mounted-thread",
                    None,
                )?,
            )
            .await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        assert!(runtime.lookup(&key(&runtime, &owner)).await.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn shared_runtime_tickets_redeem_without_a_thread_and_only_once() -> TestResult {
        let runtime =
            Runtime::configured(&json!({"enabled":true,"headless":true,"scope":"shared"}))
                .ok_or("enabled browser runtime was not configured")?;
        let owner = auth("org-a", Uuid::new_v4(), "user-a");
        runtime.insert_test_session(&owner, Some(THREAD)).await?;
        let response = ticket(
            Path(AGENT.into()),
            request(
                &runtime,
                &owner,
                Method::POST,
                "/api/agents/code-agent/browser/stream-ticket",
                Some(json!({"threadId":THREAD})),
            )?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let issued = body(response).await?;
        let issued_ticket = issued["ticket"].as_str().ok_or("missing stream ticket")?;
        let shared_key = key(&runtime, &owner);
        assert!(shared_key.thread_id.is_none());
        let mut tickets = runtime.tickets.lock().await;
        let now = Instant::now();
        assert_eq!(tickets.lookup(issued_ticket, AGENT, None, true, now), Some((shared_key, None)));
        assert!(tickets.consume(issued_ticket, now));
        assert!(!tickets.consume(issued_ticket, now));
        Ok(())
    }

    #[tokio::test]
    async fn shared_mode_ticket_without_thread_redeems_for_any_thread_and_only_once() -> TestResult
    {
        let runtime =
            Runtime::configured(&json!({"enabled":true,"headless":true,"scope":"shared"}))
                .ok_or("enabled browser runtime was not configured")?;
        let owner = auth("org-a", Uuid::new_v4(), "user-a");
        runtime.insert_test_session(&owner, Some(THREAD)).await?;
        let response = ticket(
            Path(AGENT.into()),
            request(
                &runtime,
                &owner,
                Method::POST,
                "/api/agents/code-agent/browser/stream-ticket",
                None,
            )?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let issued = body(response).await?;
        let ticket = issued["ticket"].as_str().ok_or("missing stream ticket")?;
        let threaded_key = key(&runtime, &owner);
        assert!(threaded_key.thread_id.is_none());
        let mut tickets = runtime.tickets.lock().await;
        let now = Instant::now();
        assert_eq!(tickets.lookup(ticket, AGENT, Some(THREAD), true, now), Some((threaded_key, None)));
        assert!(tickets.consume(ticket, now));
        assert!(!tickets.consume(ticket, now));
        Ok(())
    }
}
