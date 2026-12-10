//! Async Rig transport: lifecycle inside a runtime, and incremental streaming.

use std::collections::BTreeMap;
use std::error::Error;
use std::time::Duration;

use factory_turn::provider::WireRequest;
use factory_turn::rig_http::RigHttp;
use futures_util::StreamExt;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::timeout;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

fn request() -> WireRequest {
    WireRequest {
        path: "/responses".to_owned(),
        headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
        body: json!({"model": "m", "input": [], "stream": true}),
    }
}

#[tokio::test]
async fn async_transport_constructs_and_drops_inside_runtime() -> TestResult {
    let http = RigHttp::new("http://127.0.0.1:9")?;
    let clone = http.clone();
    drop(http);
    drop(clone);
    Ok(())
}

#[tokio::test]
async fn stream_yields_first_chunk_before_server_finishes() -> TestResult {
    timeout(Duration::from_secs(5), check_incremental_transport()).await?
}

async fn check_incremental_transport() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let (release_tx, release_rx) = oneshot::channel::<()>();

    let mut tasks = JoinSet::<TestResult>::new();
    tasks.spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let mut seen = Vec::new();
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buf).await?;
            if n == 0 {
                return Err("client closed before sending headers".into());
            }
            seen.extend_from_slice(&buf[..n]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                  transfer-encoding: chunked\r\nconnection: close\r\n\r\n\
                  5\r\nhello\r\n",
            )
            .await?;
        socket.flush().await?;
        release_rx.await?;
        socket.write_all(b"5\r\nworld\r\n0\r\n\r\n").await?;
        Ok(())
    });

    let http = RigHttp::new(base)?;
    let reply = http.send_stream(&request()).await?;
    assert_eq!(reply.status, 200);
    let mut body = reply.body;
    let first = body.next().await.ok_or("missing first chunk")??;
    assert_eq!(
        &first[..],
        b"hello",
        "first chunk arrives before the server finishes"
    );

    release_tx.send(()).map_err(|()| "server stopped waiting")?;
    let mut rest = Vec::new();
    while let Some(chunk) = body.next().await {
        rest.extend_from_slice(&chunk?);
    }
    assert_eq!(rest, b"world");
    tasks.join_next().await.ok_or("missing server task")???;
    Ok(())
}
