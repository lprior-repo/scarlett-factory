use super::*;
use crate::units::browser::Runtime;
use axum::{Extension, response::Html, routing::get};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

const BASE: &str = "/api/agents/code-agent/browser";
type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;
async fn next(client: &mut Client) -> TestResult<String> {
    let message = timeout(Duration::from_secs(30), client.next())
        .await?
        .ok_or("stream ended")??;
    Ok(message.into_text()?.to_string())
}
async fn wait_status(client: &mut Client, expected: &str) -> TestResult<()> {
    for _ in 0..32 {
        let text = next(client)
            .await
            .map_err(|error| format!("waiting for browser status {expected}: {error}"))?;
        if text.starts_with('{') && serde_json::from_str::<Value>(&text)?["status"] == expected {
            return Ok(());
        }
    }
    Err(format!("browser stream did not report {expected}").into())
}
async fn get_frame(client: &mut Client) -> TestResult<()> {
    let mut viewport = false;
    let mut url = false;
    for _ in 0..32 {
        let text = next(client).await.map_err(|error| {
            let phase = if !url {
                "browser URL"
            } else if !viewport {
                "browser viewport"
            } else {
                "first JPEG frame"
            };
            format!("waiting for {phase}: {error}")
        })?;
        if text.starts_with('{') {
            let event: Value = serde_json::from_str(&text)?;
            viewport |= event["viewport"]["width"]
                .as_u64()
                .is_some_and(|width| width >= 300);
            url |= event["url"]
                .as_str()
                .is_some_and(|url| url.ends_with("/page"));
        } else if viewport && url {
            let bytes = base64::engine::general_purpose::STANDARD.decode(text)?;
            assert!(bytes.starts_with(&[255, 216, 255]) && bytes.ends_with(&[255, 217]));
            return Ok(());
        }
    }
    Err("no page JPEG after viewport and URL".into())
}
async fn reject(url: &str, origin: Option<&str>, expected: StatusCode) -> TestResult {
    let mut request = url.into_client_request()?;
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse()?);
    }
    rejected_upgrade(request, expected).await
}

async fn rejected_upgrade(request: axum::http::Request<()>, expected: StatusCode) -> TestResult {
    let Err(Error::Http(response)) = connect_async(request).await else {
        return Err("expected WebSocket handshake rejection".into());
    };
    assert_eq!(response.status(), expected);
    Ok(())
}

async fn approved_goto(router: &Router, id: &str, url: &str, ctx: Value) -> TestResult<(StatusCode, Value)> {
    let path = "/api/agents/code-agent/tools/browser_goto/execute";
    let input = json!({"toolCallId":id,"data":{"url":url},"requestContext":ctx});
    let (status, pending) = send(router, Method::POST, path, Some(input.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
    assert_eq!(pending["status"], "requires-approval");
    let (status, approved) = send(router, Method::POST, "/api/agents/code-agent/approve-tool-call",
        Some(json!({"runId":pending["runId"],"toolCallId":id}))).await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    send(router, Method::POST, path, Some(input)).await
}
#[tokio::test]
async fn owned_page_stream_binds_ticket_relays_input_and_closes_all_viewers() -> TestResult {
    let fx = fixture().await?;
    let browser=Runtime::configured(&json!({"enabled":true,"scope":"thread","headless":true,"viewport":{"width":800,"height":600}})).ok_or("browser disabled")?;
    let router = router_for(&fx).await?.layer(Extension(browser.clone()));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = tower::ServiceBuilder::new()
        .map_request(|request: Request<hyper::body::Incoming>| request.map(Body::new))
        .layer(axum::middleware::from_fn(crate::host_gate::host_gate))
        .map_request(crate::units::route_on_hono_path)
        .service(router.clone());
    let (stop, done) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::http1_serve::serve(listener, app, async move {
        let _ = done.await;
    }));
    let page = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/page", page.local_addr()?);
    let clicked = std::sync::Arc::new(tokio::sync::Notify::new());
    let hit = clicked.clone();
    let pages=Router::new().route("/page",get(||async{Html(r#"<!doctype html><a href="/clicked" style="position:fixed;inset:0;background:green">Click the test link</a>"#)})).route("/clicked",get(move ||async move{hit.notify_one();"success"}));
    let site = tokio::spawn(async move { axum::serve(page, pages).await });
    let (_, before) = send(
        &router,
        Method::GET,
        &format!("{BASE}/session?threadId=one"),
        None,
    )
    .await?;
    assert_eq!(
        before,
        json!({"hasSession":false,"screencastAvailable":true})
    );
    let (status, issued) = send(
        &router,
        Method::POST,
        &format!("{BASE}/stream-ticket"),
        Some(json!({"threadId":"one"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(issued["expiresIn"], 30);
    let ticket = issued["ticket"].as_str().ok_or("missing ticket")?;
    let ws = format!("ws://{address}/browser/code-agent/stream?threadId=one");
    let upgrade = format!("{ws}&ticket={ticket}");
    let origin = format!("http://{address}");
    let local = |url: &str| -> TestResult<_> {
        let mut request = url.into_client_request()?;
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse()?);
        Ok(request)
    };
    reject(&upgrade, None, StatusCode::UNAUTHORIZED).await?;
    reject(&upgrade.replace("threadId=one", "threadId=two"), Some(&origin), StatusCode::NOT_FOUND).await?;
    reject(&upgrade.replace("code-agent", "workflow-builder"), Some(&origin), StatusCode::NOT_FOUND).await?;
    reject(&upgrade.replace("code-agent", "no-such-agent"), Some(&origin), StatusCode::NOT_FOUND).await?;
    reject(&upgrade, Some("https://other.invalid"), StatusCode::UNAUTHORIZED).await?;
    let (status, expired) = send(&router, Method::POST, &format!("{BASE}/stream-ticket"),
        Some(json!({"threadId":"one"}))).await?;
    assert_eq!(status, StatusCode::OK);
    let expired = expired["ticket"].as_str().ok_or("missing second ticket")?;
    browser.expire_ticket(expired).await;
    reject(&format!("{ws}&ticket={expired}"), Some(&origin), StatusCode::NOT_FOUND).await?;
    let (mut first, response) = connect_async(local(&upgrade)?).await?;
    assert_eq!(response.status(), 101);
    assert_eq!(
        serde_json::from_str::<Value>(
            &next(&mut first)
                .await
                .map_err(|error| format!("waiting for connected status: {error}"))?
        )?["status"],
        "connected"
    );
    wait_status(&mut first, "browser_starting").await?;
    reject(&upgrade, Some(&origin), StatusCode::NOT_FOUND).await?;
    wait_status(&mut first, "streaming").await?;
    let (_, launched) = send(
        &router,
        Method::GET,
        &format!("{BASE}/session?threadId=one"),
        None,
    )
    .await?;
    assert_eq!(
        launched,
        json!({"hasSession":true,"screencastAvailable":true})
    );
    let path = "/api/agents/code-agent/tools/browser_goto";
    let (_, tool) = send(&router, Method::GET, path, None).await?;
    assert_eq!(tool["id"], "browser_goto");
    let (status, result) = approved_goto(&router, "live-viewer", &url, json!({"threadId":"one"})).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["url"], url);
    get_frame(&mut first).await?;
    let (status, snapshot) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/tools/browser_snapshot/execute",
        Some(json!({"data":{},"requestContext":{"threadId":"one"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert!(snapshot["nodes"].as_array().is_some_and(|nodes| nodes.iter().any(|node| {
        node["role"]["value"] == "link" && node["name"]["value"] == "Click the test link"
    })), "{snapshot}");
    for (id, expected) in [("one", true), ("two", false)] {
        let (_, probe) = send(
            &router,
            Method::GET,
            &format!("{BASE}/session?threadId={id}"),
            None,
        )
        .await?;
        assert_eq!(
            probe,
            json!({"hasSession":expected,"screencastAvailable":true})
        );
    }
    reject(&ws, Some(&origin), StatusCode::BAD_REQUEST).await?;
    let mut scoped = local(&ws)?;
    scoped.headers_mut().insert("x-scarlett-project", V1_PROJECT.parse()?);
    let (mut second, response) = connect_async(scoped).await?;
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    get_frame(&mut second).await?;
    first.close(None).await?;
    for event in ["mousePressed", "mouseReleased"] {
        second.send(Message::Text(json!({"type":"mouse","eventType":event,"x":80,"y":60,"button":"left","clickCount":1}).to_string().into())).await?;
    }
    timeout(Duration::from_secs(30), clicked.notified())
        .await
        .map_err(|error| format!("timed out waiting for browser click navigation: {error}"))?;
    let (_, closed) = send(
        &router,
        Method::POST,
        &format!("{BASE}/close"),
        Some(json!({"threadId":"one"})),
    )
    .await?;
    assert_eq!(closed, json!({"success":true}));
    timeout(Duration::from_secs(30), async {
        loop {
            if next(&mut second)
                .await
                .map_err(|error| format!("waiting for second viewer close event: {error}"))?
                .contains("browser_closed")
            {
                return Ok::<(), Box<dyn std::error::Error>>(());
            }
        }
    })
    .await
    .map_err(|error| format!("waiting for second viewer browser_closed timeout: {error}"))??;
    let (_, probe) = send(
        &router,
        Method::GET,
        &format!("{BASE}/session?threadId=one"),
        None,
    )
    .await?;
    assert_eq!(probe["hasSession"], false);
    site.abort();
    let _ = stop.send(());
    timeout(Duration::from_secs(30), server)
        .await
        .map_err(|error| format!("waiting for server shutdown: {error}"))???;
    Ok(())
}
#[tokio::test]
async fn ticket_rechecks_issuer_project_access_and_rejects_a_different_credential() -> TestResult {
    use crate::units::contract::principal::{CredentialKind, CredentialStore, NewCredential};
    let fx = fixture().await?;
    let browser = Runtime::configured(&json!({"enabled":true,"headless":true}))
        .ok_or("browser disabled")?;
    let router = router_for(&fx).await?.layer(Extension(browser));
    let project = uuid::Uuid::parse_str(V1_PROJECT)?;
    let now = jiff::Timestamp::now();
    let credentials = CredentialStore::new(fx.pool.clone());
    let issuer = uuid::Uuid::new_v4();
    let owner_token = "browser-ticket-issuer-token";
    let foreign_token = "browser-ticket-foreign-token";
    for (id, token, user_id) in [(issuer, owner_token, "issuer"), (uuid::Uuid::new_v4(), foreign_token, "other")] {
        credentials.insert(NewCredential {
            id, token, user_id, kind: CredentialKind::Token, org_id: "local",
            project_ids: &[project], default_project_id: None, run_id: None,
            sandbox_inventory: false, run_tools: false, created_at: now,
            expires_at: now + jiff::Span::new().hours(1),
        }).await?;
    }
    let request = Request::builder().method(Method::POST).uri(format!("{BASE}/stream-ticket"))
        .header(header::HOST, "localhost").header(header::ORIGIN, "http://localhost")
        .header(header::AUTHORIZATION, format!("Bearer {owner_token}"))
        .header("x-scarlett-project", V1_PROJECT).header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"threadId":"one"}"#))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let issued: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    let ticket = issued["ticket"].as_str().ok_or("missing ticket")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let origin = format!("http://{address}");
    let url = format!("ws://{address}/browser/code-agent/stream?threadId=one&ticket={ticket}");
    let mut foreign = url.as_str().into_client_request()?;
    foreign.headers_mut().insert(header::ORIGIN, origin.parse()?);
    foreign.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {foreign_token}").parse()?);
    rejected_upgrade(foreign, StatusCode::NOT_FOUND).await?;
    sqlx::query("UPDATE scarlett_api_credentials SET project_ids = '{}' WHERE id = $1")
        .bind(issuer).execute(&fx.pool).await?;
    reject(&url, Some(&origin), StatusCode::NOT_FOUND).await?;
    sqlx::query("UPDATE scarlett_api_credentials SET project_ids = ARRAY[$2::uuid] WHERE id = $1")
        .bind(issuer).bind(project).execute(&fx.pool).await?;
    let mut restored = url.as_str().into_client_request()?;
    restored.headers_mut().insert(header::ORIGIN, origin.parse()?);
    let (mut socket, response) = connect_async(restored).await?;
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    socket.close(None).await?;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn oversized_tickets_and_unscoped_or_unsafe_navigations_are_rejected() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?.layer(Extension(
        Runtime::configured(&json!({"enabled":true,"headless":true})).unwrap(),
    ));
    let (status, body) = send(
        &router,
        Method::POST,
        &format!("{BASE}/stream-ticket"),
        Some(json!({"threadId":"x".repeat(4096)})),
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["error"], "Request body too large");
    for (url, ctx, reason) in [
        ("file:///invalid", json!({"threadId":"t"}), "HTTP"),
        ("http://localhost/", json!({}), "threadId"),
    ] {
        let (status, result) = approved_goto(&router, reason, url, ctx).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
        assert!(
            result["error"].as_str().is_some_and(|s| s.contains(reason)),
            "{result}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn model_calls_reach_thread_browser_tools_for_stream_and_generate() -> TestResult {
    use crate::units::agent_generate::ProviderEndpointOverride;
    use axum::{Json, response::IntoResponse, routing::post};
    let fx = fixture().await?;
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = requests.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let model=Router::new().route("/v1/responses",post(move|Json(body):Json<Value>|{
        let captured=captured.clone();async move {
            let complete=body["input"].as_array().is_some_and(|items| items.iter().any(|i|i["type"]=="function_call_output"));
            let stream=body["stream"]==true;
            captured.lock().unwrap().push(body);
            let item=if complete{json!({"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"Browser checked"}]})}else{json!({"id":"fc_1","type":"function_call","call_id":"call_1","name":"browser_close","arguments":"{}","status":"completed"})};
            let response=json!({"id":"resp_1","status":"completed","output":[item],"usage":{"input_tokens":4,"output_tokens":2,"total_tokens":6}});
            if !stream{return Json(response).into_response();}
            let mut frames=if complete {vec![json!({"type":"response.output_text.delta","item_id":"msg_1","delta":"Browser checked"})]}else{vec![
                json!({"type":"response.output_item.added","output_index":0,"item":{"id":"fc_1","call_id":"call_1","type":"function_call","name":"browser_close","arguments":"","status":"in_progress"}}),
                json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"fc_1","delta":"{}"}),
                json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":"fc_1","arguments":"{}"}),
                json!({"type":"response.output_item.done","output_index":0,"item":item})]};
            frames.push(json!({"type":"response.completed","response":response}));
            let mut s=frames.iter().map(|frame|format!("data: {frame}\n\n")).collect::<String>();s.push_str("data: [DONE]\n\n");
            ([(header::CONTENT_TYPE,"text/event-stream")],s).into_response()
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, model).await });
    let router = router_for(&fx)
        .await?
        .layer(Extension(
            Runtime::configured(&json!({"enabled":true,"headless":true})).unwrap(),
        ))
        .layer(Extension(ProviderEndpointOverride {
            base,
            key: "unused-local".into(),
        }));
    for mode in ["generate", "stream"] {
        requests.lock().unwrap().clear();
        let (status,_,bytes)=raw(&router,Method::POST,&format!("/api/agents/code-agent/{mode}"),Some(json!({"model":"openai/gpt-4o-mini","messages":[{"role":"user","content":"Close the browser"}],"activeTools":["browser_close"],"memory":{"thread":format!("browser-{mode}"),"resource":"local"}}))).await?;
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::OK, "{mode}: {text}");
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 2, "{mode}: {text}");
        assert_eq!(captured[0]["tools"][0]["name"], "browser_close");
        let output = captured[1]["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .ok_or("missing tool output")?;
        assert_eq!(
            serde_json::from_str::<Value>(output["output"].as_str().ok_or("output not JSON")?)?,
            json!({"closed":false})
        );
        assert!(text.contains("Browser checked"), "{mode}: {text}");
    }
    server.abort();
    Ok(())
}
