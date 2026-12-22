use std::collections::BTreeMap;
use std::error::Error;
use std::time::Duration;

use futures_util::StreamExt;
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::rig_http::RigHttp;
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
        headers: BTreeMap::from([
            ("authorization".to_owned(), "Bearer test-key".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]),
        body: json!({
            "model": "gpt-4o-mini",
            "input": [
                {"content": "Be helpful", "role": "system"},
                {"content": [{"text": "Say hi exactly.", "type": "input_text"}], "role": "user"}
            ],
            "stream": true
        }),
    }
}

struct CapturedRequest {
    request_line: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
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
    let base = format!("http://{}/v1", listener.local_addr()?);
    let (release_tx, release_rx) = oneshot::channel::<()>();

    let mut tasks = JoinSet::<Result<CapturedRequest, Box<dyn Error + Send + Sync>>>::new();
    tasks.spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let mut seen = Vec::new();
        let header_end = loop {
            if let Some(index) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                break index;
            }
            let n = socket.read(&mut buf).await?;
            if n == 0 {
                return Err("client closed before sending headers".into());
            }
            seen.extend_from_slice(&buf[..n]);
        };
        let head = std::str::from_utf8(&seen[..header_end])?;
        let mut lines = head.split("\r\n");
        let request_line = lines.next().ok_or("missing request line")?.to_owned();
        let headers: BTreeMap<String, String> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        let content_length = headers
            .get("content-length")
            .ok_or("missing content-length")?
            .parse::<usize>()?;
        let body_start = header_end + 4;
        let body_end = body_start + content_length;
        while seen.len() < body_end {
            let n = socket.read(&mut buf).await?;
            if n == 0 {
                return Err("client closed before sending the full body".into());
            }
            seen.extend_from_slice(&buf[..n]);
        }
        let captured = CapturedRequest {
            request_line,
            headers,
            body: seen[body_start..body_end].to_vec(),
        };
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
        Ok(captured)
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
    let received = tasks.join_next().await.ok_or("missing server task")???;
    assert_eq!(received.request_line, "POST /v1/responses HTTP/1.1");
    assert_eq!(
        received.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        received.headers.get("authorization").map(String::as_str),
        Some("Bearer test-key")
    );
    let body: serde_json::Value = serde_json::from_slice(&received.body)?;
    assert_eq!(
        body,
        json!({
            "model": "gpt-4o-mini",
            "input": [
                {"content": "Be helpful", "role": "system"},
                {"content": [{"text": "Say hi exactly.", "type": "input_text"}], "role": "user"}
            ],
            "stream": true
        })
    );
    Ok(())
}
