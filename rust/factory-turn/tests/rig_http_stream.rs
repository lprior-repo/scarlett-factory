//! Async Rig transport: lifecycle inside a runtime, and incremental streaming.

use std::collections::BTreeMap;

use factory_turn::provider::WireRequest;
use factory_turn::rig_http::RigHttp;
use futures_util::StreamExt;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

fn request() -> WireRequest {
    WireRequest {
        path: "/responses".to_owned(),
        headers: BTreeMap::from([("content-type".to_owned(), "application/json".to_owned())]),
        body: json!({"model": "m", "input": [], "stream": true}),
    }
}

#[tokio::test]
async fn async_transport_constructs_and_drops_inside_runtime() {
    let http = RigHttp::new("http://127.0.0.1:9").expect("client builds");
    let clone = http.clone();
    drop(http);
    drop(clone);
}

#[tokio::test]
async fn stream_yields_first_chunk_before_server_finishes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (release_tx, release_rx) = oneshot::channel::<()>();

    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 8192];
        let mut seen = Vec::new();
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buf).await.expect("read");
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                  transfer-encoding: chunked\r\nconnection: close\r\n\r\n\
                  5\r\nhello\r\n",
            )
            .await
            .expect("write first chunk");
        socket.flush().await.expect("flush");
        release_rx.await.expect("release");
        socket
            .write_all(b"5\r\nworld\r\n0\r\n\r\n")
            .await
            .expect("write rest");
    });

    let http = RigHttp::new(base).expect("client builds");
    let reply = http.send_stream(&request()).await.expect("stream starts");
    assert_eq!(reply.status, 200);
    let mut body = reply.body;
    let first = body
        .next()
        .await
        .expect("first chunk present")
        .expect("first chunk ok");
    assert_eq!(
        &first[..],
        b"hello",
        "first chunk arrives before the server finishes"
    );

    release_tx.send(()).expect("server waiting");
    let mut rest = Vec::new();
    while let Some(chunk) = body.next().await {
        rest.extend_from_slice(&chunk.expect("chunk ok"));
    }
    assert_eq!(rest, b"world");
    server.await.expect("server task");
}
