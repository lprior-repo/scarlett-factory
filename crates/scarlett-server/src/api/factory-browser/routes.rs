use super::super::{
    factory_route_registry, native_json, parity::mastra::stored_scope::StoredScope,
};
use super::{AGENT, BrowserScope, Runtime, viewer};
use axum::{
    body::to_bytes,
    extract::{FromRequestParts, Path, Request, ws::WebSocketUpgrade},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};

fn query(request: &Request, key: &str) -> Option<String> {
    url::form_urlencoded::parse(request.uri().query()?.as_bytes())
        .find(|(field, _)| field == key)
        .map(|(_, v)| v.into_owned())
}
async fn scope(
    request: Request,
    agent: &str,
    with_body: bool,
) -> Result<(BrowserScope, axum::http::request::Parts), Response> {
    let Some(auth) = StoredScope::of(request.extensions()).cloned() else {
        return Err(native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({"error":"Internal Server Error"}),
            request.headers(),
        ));
    };
    let mut thread = query(&request, "threadId");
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
        Some(rt) if agent == AGENT && key.thread_id.is_some() => {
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
        return factory_route_registry::not_found(&parts.headers);
    };
    if agent != AGENT {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"No browser session for this agent"}),
            &parts.headers,
        );
    }
    let result = rt
        .tickets
        .lock()
        .await
        .issue(rt.session_key(key), Instant::now());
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
        return factory_route_registry::not_found(&parts.headers);
    };
    if agent != AGENT {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"No browser session for this agent"}),
            &parts.headers,
        );
    }
    match rt.close(&rt.session_key(key)).await {
        Ok(true) => native_json(StatusCode::OK, json!({"success":true}), &parts.headers),
        Ok(false) => factory_route_registry::not_found(&parts.headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Failed to close browser"}),
            &parts.headers,
        ),
    }
}
async fn stream_allowed(rt: &Runtime, key: &BrowserScope, ticket: Option<&str>) -> bool {
    match ticket {
        Some(ticket) => rt.tickets.lock().await.consume(ticket, key, Instant::now()),
        None => rt.lookup(key).await.is_some(),
    }
}
pub(in crate::units) async fn stream(Path(agent): Path<String>, request: Request) -> Response {
    let ticket = query(&request, "ticket");
    let (key, mut parts) = match scope(request, &agent, false).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(rt) = parts.extensions.get::<Arc<Runtime>>().cloned() else {
        return factory_route_registry::not_found(&parts.headers);
    };
    if agent != AGENT {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"No browser session for this agent"}),
            &parts.headers,
        );
    }
    let key = rt.session_key(key);
    if !stream_allowed(&rt, &key, ticket.as_deref()).await {
        return factory_route_registry::not_found(&parts.headers);
    }
    let Ok(permit) = rt.viewers.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(error) => return error.into_response(),
    };
    upgrade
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
        runtime_with_scope("thread").await
    }

    async fn runtime_with_scope(scope: &str) -> Result<Arc<Runtime>, Box<dyn Error>> {
        Runtime::configured(&json!({"enabled":true,"headless":true,"scope":scope}))
            .ok_or("enabled browser runtime was not configured".into())
    }

    fn websocket_request(
        runtime: &Arc<Runtime>,
        auth: &StoredScope,
        uri: &str,
    ) -> Result<Request, Box<dyn Error>> {
        let mut request = request(runtime, auth, Method::GET, uri, None)?;
        let headers = request.headers_mut();
        headers.insert("connection", "upgrade".parse()?);
        headers.insert("upgrade", "websocket".parse()?);
        headers.insert("sec-websocket-version", "13".parse()?);
        headers.insert("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==".parse()?);
        Ok(request)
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
    async fn shared_mode_ticket_matches_stream_and_cannot_replay_or_cross_project() -> TestResult {
        let runtime = runtime_with_scope("shared").await?;
        let owner = auth("org-a", Uuid::new_v4(), "user-a");
        let other_project = auth("org-a", Uuid::new_v4(), "user-b");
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
        let ticket = issued["ticket"].as_str().ok_or("missing stream ticket")?;
        let uri = format!("/browser/code-agent/stream?threadId={THREAD}&ticket={ticket}");

        let response = stream(
            Path(AGENT.into()),
            websocket_request(&runtime, &other_project, &uri)?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = stream(
            Path(AGENT.into()),
            websocket_request(&runtime, &owner, &uri)?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

        let response = stream(
            Path(AGENT.into()),
            websocket_request(&runtime, &owner, &uri)?,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn tickets_and_streams_cannot_cross_organization_or_project() -> TestResult {
        let runtime = runtime().await?;
        let project_a = Uuid::new_v4();
        let owner = auth("org-a", project_a, "user-a");
        let other_project = auth("org-a", Uuid::new_v4(), "user-b");
        let other_org = auth("org-c", project_a, "user-c");
        let missing = auth("org-a", Uuid::new_v4(), "user-d");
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
        let owner_key = key(&runtime, &owner);
        assert!(stream_allowed(&runtime, &owner_key, Some(issued_ticket)).await);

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
        let issued = body(response).await?;
        let issued_ticket = issued["ticket"].as_str().ok_or("missing stream ticket")?;
        let uri = format!("/browser/code-agent/stream?threadId={THREAD}&ticket={issued_ticket}");
        let mut statuses = Vec::new();
        for scope in [&other_project, &other_org, &missing] {
            let response = stream(
                Path(AGENT.into()),
                request(&runtime, scope, Method::GET, &uri, None)?,
            )
            .await;
            statuses.push(response.status());
        }
        let response = stream(
            Path(AGENT.into()),
            request(
                &runtime,
                &owner,
                Method::GET,
                "/browser/code-agent/stream?threadId=mounted-thread&ticket=nonexistent",
                None,
            )?,
        )
        .await;
        statuses.push(response.status());
        assert_eq!(statuses, vec![StatusCode::NOT_FOUND; 4]);
        assert!(stream_allowed(&runtime, &owner_key, Some(issued_ticket)).await);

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
        assert!(stream_allowed(&runtime, &owner_key, None).await);
        Ok(())
    }
}
