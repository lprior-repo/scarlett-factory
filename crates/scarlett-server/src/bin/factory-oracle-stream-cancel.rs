use std::{convert::Infallible, error::Error, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use axum::{
    Router, body::Body, extract::State, http::StatusCode, response::Response, routing::post,
};
use futures_util::{StreamExt, stream};
use rig_reqwest::reqwest::{self, header};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::{
    net::TcpListener,
    sync::{Mutex, Notify, oneshot},
    time::timeout,
};

const FACTORY_BASE: &str = "http://127.0.0.1:4127";
const UPSTREAM_BASE: &str = "http://127.0.0.1:4131/v1/responses";
const PROXY_ADDRESS: &str = "127.0.0.1:4132";
const THREAD: &str = "cancel-existing";
const MARKER: &str = "[stream-cancel]";

#[derive(Clone)]
struct ProxyState {
    client: reqwest::Client,
    upstream_url: String,
    held: Arc<Mutex<Option<HeldResponse>>>,
}

struct HeldResponse {
    tail: String,
    sender: oneshot::Sender<String>,
    closed: Arc<Notify>,
}

struct CloseSignal(Arc<Notify>);

impl Drop for CloseSignal {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

async fn proxy_response(
    State(state): State<ProxyState>,
    request: axum::extract::Request,
) -> Result<Response, StatusCode> {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let request_json: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let cancel = request_json["input"]
        .as_array()
        .and_then(|input| input.last())
        .and_then(|item| item["content"].as_array())
        .is_some_and(|content| content.iter().any(|part| part["text"] == MARKER));
    let mut upstream_request = state
        .client
        .request(parts.method, &state.upstream_url)
        .body(body);
    if let Some(content_type) = parts.headers.get(header::CONTENT_TYPE) {
        upstream_request = upstream_request.header(header::CONTENT_TYPE, content_type);
    }
    let upstream = upstream_request
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let status = upstream.status();
    if status != StatusCode::OK {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let body = upstream.text().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !cancel {
        let mut response = Response::builder().status(status);
        if let Some(content_type) = content_type {
            response = response.header(header::CONTENT_TYPE, content_type);
        }
        return response
            .body(Body::from(body))
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR);
    }
    let frames = body.split("\n\n").collect::<Vec<_>>();
    let delta = frames
        .iter()
        .position(|frame| frame.starts_with("event: response.output_text.delta\n"))
        .ok_or(StatusCode::BAD_GATEWAY)?;
    let terminal = frames[delta + 1..].join("\n\n");
    ensure_terminal_frame(&terminal).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let prefix = format!("{}\n\n", frames[..=delta].join("\n\n"));
    let (sender, receiver) = oneshot::channel();
    let closed = Arc::new(Notify::new());
    let old = state.held.lock().await.replace(HeldResponse {
        tail: terminal,
        sender,
        closed: Arc::clone(&closed),
    });
    if old.is_some() {
        return Err(StatusCode::CONFLICT);
    }
    let output = stream::unfold(
        (Some(prefix), Some(receiver), CloseSignal(closed)),
        |(prefix, receiver, close_signal)| async move {
            if let Some(prefix) = prefix {
                return Some((Ok::<_, Infallible>(prefix), (None, receiver, close_signal)));
            }
            let receiver = receiver?;
            let tail = receiver.await.ok()?;
            Some((Ok(tail), (None, None, close_signal)))
        },
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(output))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

fn ensure_terminal_frame(terminal: &str) -> Result<()> {
    ensure!(
        terminal
            .split("\n\n")
            .any(|frame| frame.starts_with("event: response.completed\n")),
        "fake provider response has no completion frame"
    );
    Ok(())
}

async fn snapshot(pool: &PgPool) -> Result<Value> {
    let value = sqlx::query_scalar::<_, Value>(
        "SELECT json_build_object(\
            'messages', (SELECT coalesce(json_agg(m ORDER BY m.id),'[]') FROM scarlett_messages m WHERE thread_id=$1),\
            'pending', (SELECT json_agg(\"pendingMessageTokens\") FROM scarlett_observational_memory WHERE \"threadId\"=$1)\
        )",
    )
    .bind(THREAD)
    .fetch_one(pool)
    .await?;
    Ok(value)
}

async fn send_turn(
    client: &reqwest::Client,
    pool: &PgPool,
    text: &str,
    cancel_at_delta: bool,
) -> Result<Option<Value>> {
    let request = json!({
        "messages": text,
        "model": "openai/gpt-4o-mini",
        "instructions": "Be helpful",
        "activeTools": [],
        "memory": {"thread": THREAD, "resource": "local"}
    });
    let response = timeout(
        Duration::from_secs(8),
        client
            .post(format!("{FACTORY_BASE}/api/agents/code-agent/stream"))
            .json(&request)
            .send(),
    )
    .await
    .context("Factory stream request timed out")??;
    ensure!(
        response.status() == StatusCode::OK,
        "Factory stream returned {}",
        response.status()
    );
    let mut chunks = response.bytes_stream();
    let mut buffer = String::new();
    let mut finish = false;
    while let Some(chunk) = timeout(Duration::from_secs(8), chunks.next())
        .await
        .context("Factory stream body timed out")?
    {
        buffer.push_str(&String::from_utf8_lossy(&chunk?));
        while let Some(end) = buffer.find("\n\n") {
            let frame = buffer[..end].to_owned();
            buffer.drain(..end + 2);
            let Some(raw) = frame.strip_prefix("data: ") else {
                continue;
            };
            let event: Value = match serde_json::from_str(raw) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if event["type"] == "text-delta"
                && event["payload"]["text"] == format!("oracle:{text}")
                && cancel_at_delta
            {
                return Ok(Some(snapshot(pool).await?));
            }
            if event["type"] == "finish" {
                finish = true;
            }
        }
    }
    ensure!(
        !cancel_at_delta,
        "stream ended before its cancellable text delta"
    );
    ensure!(finish, "stream ended before its finish event");
    Ok(None)
}

fn is_disposable_database_url(raw: &str) -> Result<bool> {
    let parsed = url::Url::parse(raw)?;
    let expected_port = std::env::var("SCARLETT_PARITY_PG_PORT")
        .unwrap_or_else(|_| "54339".to_owned())
        .parse::<u16>()?;
    Ok(matches!(parsed.scheme(), "postgres" | "postgresql")
        && parsed.username() == "factory"
        && matches!(parsed.password(), None | Some("factory"))
        && parsed.host_str() == Some("127.0.0.1")
        && parsed.port() == Some(expected_port)
        && parsed.path() == "/scarlett_rust_parity"
        && parsed.query().is_none()
        && parsed.fragment().is_none())
}

fn guarded_database_url() -> Result<String> {
    ensure!(
        std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() == Ok("yes"),
        "SCARLETT_PARITY_DISPOSABLE_DB=yes is required"
    );
    let raw = std::env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    ensure!(
        is_disposable_database_url(&raw)?,
        "stream cancel oracle requires the disposable loopback parity database"
    );
    Ok(raw)
}

async fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let kind = args.next().context("expected original or native kind")?;
    ensure!(
        matches!(kind.as_str(), "original" | "native"),
        "unknown oracle kind"
    );
    let database_url = args.next().context("expected disposable database URL")?;
    ensure!(args.next().is_none(), "unexpected command-line arguments");
    ensure!(
        is_disposable_database_url(&database_url)?,
        "database URL argument is not the disposable loopback parity database"
    );
    let guarded_database_url = guarded_database_url()?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&guarded_database_url)
        .await?;
    let proxy_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let proxy_state = ProxyState {
        client: proxy_client,
        upstream_url: UPSTREAM_BASE.to_owned(),
        held: Arc::new(Mutex::new(None)),
    };
    let held_state = Arc::clone(&proxy_state.held);
    let listener = TcpListener::bind(PROXY_ADDRESS).await?;
    let proxy = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/responses", post(proxy_response))
                .with_state(proxy_state),
        )
        .await
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()?;
    let outcome = async {
        send_turn(&client, &pool, "Persist this seed.", false).await?;
        let before = snapshot(&pool).await?;
        ensure!(
            before["messages"]
                .as_array()
                .is_some_and(|rows| rows.len() == 2),
            "seed turn did not persist two messages"
        );
        ensure!(
            before["pending"]
                .as_array()
                .is_some_and(|rows| rows.len() == 1),
            "seed turn did not persist one pending-token row"
        );
        ensure!(
            before["pending"][0]
                .as_i64()
                .is_some_and(|tokens| tokens > 0),
            "seed turn pending-token count is not positive"
        );
        let in_flight = send_turn(&client, &pool, MARKER, true)
            .await?
            .context("cancellable turn returned no database snapshot")?;
        let held = held_state
            .lock()
            .await
            .take()
            .context("provider proxy did not retain the terminal SSE frames")?;
        let upstream_closed = timeout(Duration::from_secs(2), held.closed.notified())
            .await
            .is_ok();
        let after = snapshot(&pool).await?;
        ensure!(
            in_flight["messages"] == before["messages"],
            "partial text saved messages before client disconnect"
        );
        ensure!(
            after["messages"] == before["messages"],
            "disconnect before terminal frame saved messages"
        );
        if kind == "native" {
            ensure!(
                upstream_closed,
                "native disconnect did not release the held stream response"
            );
            ensure!(
                in_flight["pending"] == before["pending"],
                "partial text published pending tokens"
            );
            ensure!(
                after["pending"] == before["pending"],
                "disconnect published pending tokens"
            );
        }
        if !upstream_closed {
            let _ = held.sender.send(held.tail);
            timeout(Duration::from_secs(2), held.closed.notified())
                .await
                .context("proxy response did not close after terminal frames were released")?;
        }
        send_turn(&client, &pool, "Finish unrelated app traffic.", false).await?;
        let control = snapshot(&pool).await?;
        if kind == "native" {
            ensure!(
                control["messages"]
                    .as_array()
                    .is_some_and(|rows| rows.len() == 4),
                "only the seed and control turns may have saved"
            );
            ensure!(
                !control["messages"].to_string().contains(MARKER),
                "abandoned turn appeared in history"
            );
            ensure!(
                control["pending"][0].as_i64().unwrap_or_default()
                    > before["pending"][0].as_i64().unwrap_or_default(),
                "successful control turn did not publish pending tokens"
            );
        }
        let snapshots = [before, in_flight, after, control];
        let counts = snapshots
            .iter()
            .map(|value| {
                json!({
                    "messages": value["messages"].as_array().map(Vec::len).unwrap_or_default(),
                    "pending": value["pending"]
                })
            })
            .collect::<Vec<_>>();
        Ok::<_, anyhow::Error>(json!({
            "kind": kind,
            "upstreamClosed": upstream_closed,
            "counts": counts
        }))
    }
    .await;
    proxy.abort();
    let output = outcome?;
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    run().await.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str =
        "event: response.created\ndata: {}\n\nevent: response.output_text.delta\ndata: {}\n\n";
    const TERMINAL: &str = "event: response.completed\ndata: {}\n\n";

    #[tokio::test]
    async fn cancel_proxy_holds_terminal_frames_until_client_disconnects() -> Result<()> {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await?;
        let upstream_address = upstream_listener.local_addr()?;
        let upstream_body = format!("{PREFIX}{TERMINAL}");
        let upstream = tokio::spawn(async move {
            axum::serve(
                upstream_listener,
                Router::new().route(
                    "/v1/responses",
                    post(move || {
                        let body = upstream_body.clone();
                        async move {
                            Response::builder()
                                .header(header::CONTENT_TYPE, "text/event-stream")
                                .body(Body::from(body))
                                .unwrap_or_else(|_| Response::new(Body::empty()))
                        }
                    }),
                ),
            )
            .await
        });
        let proxy_state = ProxyState {
            client: reqwest::Client::new(),
            upstream_url: format!("http://{upstream_address}/v1/responses"),
            held: Arc::new(Mutex::new(None)),
        };
        let held_state = Arc::clone(&proxy_state.held);
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await?;
        let proxy_address = proxy_listener.local_addr()?;
        let proxy = tokio::spawn(async move {
            axum::serve(
                proxy_listener,
                Router::new()
                    .route("/v1/responses", post(proxy_response))
                    .with_state(proxy_state),
            )
            .await
        });
        let response = reqwest::Client::new()
            .post(format!("http://{proxy_address}/v1/responses"))
            .json(&json!({"input":[{"content":[{"text":MARKER}]}]}))
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "proxy returned {}",
            response.status()
        );
        let mut chunks = response.bytes_stream();
        let prefix = chunks
            .next()
            .await
            .context("proxy did not send pre-delta SSE frames")??;
        ensure!(prefix == PREFIX, "proxy changed pre-delta SSE frames");
        ensure!(
            timeout(Duration::from_millis(50), chunks.next())
                .await
                .is_err(),
            "proxy released terminal SSE frames before disconnect"
        );
        let held = held_state
            .lock()
            .await
            .take()
            .context("proxy did not hold terminal SSE frames")?;
        ensure!(held.tail == TERMINAL, "proxy changed terminal SSE frames");
        let closed = Arc::clone(&held.closed);
        drop(chunks);
        timeout(Duration::from_secs(1), closed.notified())
            .await
            .context("proxy did not observe client disconnect")?;
        ensure!(
            held.sender.send(held.tail).is_err(),
            "proxy body receiver remained live after disconnect"
        );
        proxy.abort();
        upstream.abort();
        Ok(())
    }

    #[tokio::test]
    async fn proxy_rejects_non_200_upstream_responses() -> Result<()> {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await?;
        let upstream_address = upstream_listener.local_addr()?;
        let upstream = tokio::spawn(async move {
            axum::serve(
                upstream_listener,
                Router::new().route(
                    "/v1/responses",
                    post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "offline") }),
                ),
            )
            .await
        });
        let proxy_state = ProxyState {
            client: reqwest::Client::new(),
            upstream_url: format!("http://{upstream_address}/v1/responses"),
            held: Arc::new(Mutex::new(None)),
        };
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await?;
        let proxy_address = proxy_listener.local_addr()?;
        let proxy = tokio::spawn(async move {
            axum::serve(
                proxy_listener,
                Router::new()
                    .route("/v1/responses", post(proxy_response))
                    .with_state(proxy_state),
            )
            .await
        });
        let response = reqwest::Client::new()
            .post(format!("http://{proxy_address}/v1/responses"))
            .json(&json!({"input":[]}))
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::BAD_GATEWAY,
            "proxy returned {} for a non-200 upstream response",
            response.status()
        );
        proxy.abort();
        upstream.abort();
        Ok(())
    }
}
