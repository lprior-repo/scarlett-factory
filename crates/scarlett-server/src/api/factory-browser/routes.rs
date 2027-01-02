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
    let auth = match StoredScope::require(request.extensions(), request.headers()) {
        Ok(auth) => auth,
        Err(response) => return Err(*response),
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
        Ok(true) => native_json(StatusCode::OK, json!({"success":true}), &parts.headers),
        Ok(false) => factory_route_registry::not_found(&parts.headers),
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
    let key = rt.session_key(key);
    match ticket {
        Some(ticket)
            if !rt
                .tickets
                .lock()
                .await
                .consume(&ticket, &key, Instant::now()) =>
        {
            return factory_route_registry::not_found(&parts.headers);
        }
        None if rt.lookup(&key).await.is_none() => {
            return factory_route_registry::not_found(&parts.headers);
        }
        _ => {}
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
