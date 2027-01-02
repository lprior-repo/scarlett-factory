use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::e2e_support::{Caller, Stack};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const STEP: Duration = Duration::from_secs(15);

async fn connect(
    stack: &Stack,
    path: &str,
    bearer: Option<(&str, uuid::Uuid)>,
) -> anyhow::Result<Socket> {
    let base = stack.base();
    let url = format!("ws{}{path}", &base["http".len()..]);
    let mut request = url.into_client_request()?;
    let headers = request.headers_mut();
    headers.insert("origin", base.parse()?);
    headers.insert("sec-websocket-protocol", "scarlett.v1".parse()?);
    if let Some((token, project)) = bearer {
        headers.insert("authorization", format!("Bearer {token}").parse()?);
        headers.insert("x-scarlett-project", project.to_string().parse()?);
    }
    let (socket, _) = tokio::time::timeout(STEP, tokio_tungstenite::connect_async(request))
        .await??;
    Ok(socket)
}

async fn read_until(socket: &mut Socket, text: bool, needle: &str) -> anyhow::Result<String> {
    let mut seen = String::new();
    loop {
        let message = tokio::time::timeout(STEP, socket.next())
            .await
            .map_err(|_| anyhow::anyhow!("waiting for {needle:?}; saw {seen:?}"))?;
        match message {
            Some(Ok(Message::Text(frame))) if text => seen.push_str(frame.as_str()),
            Some(Ok(Message::Binary(bytes))) if !text => {
                seen.push_str(&String::from_utf8_lossy(&bytes))
            }
            Some(Ok(Message::Close(_))) | None => {
                anyhow::bail!("socket closed while waiting for {needle:?}; saw {seen:?}")
            }
            Some(Err(error)) => anyhow::bail!("{error} while waiting for {needle:?}; saw {seen:?}"),
            _ => {}
        }
        if seen.contains(needle) {
            return Ok(seen);
        }
    }
}

async fn closes(socket: &mut Socket) -> bool {
    tokio::time::timeout(STEP, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return true,
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .unwrap_or(false)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn run_terminal_exchanges_frames_and_closes_when_access_is_revoked() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("terminal-owner").await?;
    let token = stack.token(&[project]).await?;
    let owner = Caller::token(&token, project);
    let made = stack
        .post(
            &owner,
            "/api/v1/runs",
            &json!({"version":1,"cwd":"/work","target":{"path":"e2e.yaml"},"workflows":{"e2e.yaml":{"source":"version: scarlett/v1\nname: e2e\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n","files":{}}}}),
        )
        .await?;
    let run = made.json["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!run.is_empty(), "run create: {} {}", made.status, made.text);
    let path = format!("/api/v1/runs/{run}/terminal");

    let mut socket = connect(&stack, &path, Some((&token, project))).await?;
    let ready = read_until(&mut socket, true, "ready").await?;
    anyhow::ensure!(ready.contains("ready"), "no ready frame: {ready}");

    socket
        .send(Message::Binary(b"echo terminal-$((40+2))\n".to_vec().into()))
        .await?;
    let output = read_until(&mut socket, false, "terminal-42").await?;
    anyhow::ensure!(output.contains("terminal-42"), "no shell output: {output}");

    sqlx::query("UPDATE scarlett_api_credentials SET expires_at = now() - interval '1 second' WHERE token_hash = $1")
        .bind(Sha256::digest(token.as_bytes()).as_slice().to_vec())
        .execute(stack.pool())
        .await?;
    let _ = socket
        .send(Message::Binary(b"echo after-revoke\n".to_vec().into()))
        .await;
    anyhow::ensure!(
        closes(&mut socket).await,
        "terminal socket stayed open after its token was revoked"
    );

    let reopened = connect(&stack, &path, Some((&token, project))).await;
    anyhow::ensure!(reopened.is_err(), "revoked token opened a new terminal");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn browser_stream_ticket_opens_one_socket_then_is_spent() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("browser-owner").await?;
    let token = stack.token(&[project]).await?;
    let owner = Caller::token(&token, project);
    let ticket = stack
        .post(&owner, "/api/agents/any/browser/stream-ticket", &json!({"threadId":"t"}))
        .await?;
    anyhow::ensure!(ticket.status == 200, "ticket: {} {}", ticket.status, ticket.text);
    let value = ticket.json["ticket"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!value.is_empty(), "ticket missing: {}", ticket.text);
    let path = format!("/browser/any/stream?threadId=t&ticket={value}");
    let mut first = connect(&stack, &path, None).await?;
    first.close(None).await.ok();
    let second = connect(&stack, &path, None).await;
    anyhow::ensure!(second.is_err(), "a spent ticket opened a second socket");
    Ok(())
}
