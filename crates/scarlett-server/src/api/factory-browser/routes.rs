use super::super::{
    factory_request_auth::resolve_request_auth, factory_route_registry, native_json,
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
    let Ok(auth) = resolve_request_auth(&request) else {
        return Err(native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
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
    let result = rt.tickets.lock().await.issue(key, Instant::now());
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
        Ok(_) => native_json(StatusCode::OK, json!({"success":true}), &parts.headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Failed to close browser"}),
            &parts.headers,
        ),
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
    if let Some(ticket) = ticket
        && !rt
            .tickets
            .lock()
            .await
            .consume(&ticket, &key, Instant::now())
    {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"Invalid or expired upgrade ticket"}),
            &parts.headers,
        );
    }
    let Ok(permit) = rt.viewers.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let upgrade = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(error) => return error.into_response(),
    };
    let key = rt.session_key(key);
    upgrade
        .max_frame_size(4096)
        .max_message_size(4096)
        .on_upgrade(move |ws| async move {
            let _permit = permit;
            viewer::serve(ws, rt, key).await;
        })
}
