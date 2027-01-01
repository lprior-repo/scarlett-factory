use super::*;
use anyhow::Context as _;
use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, de::DeserializeOwned};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

#[derive(Deserialize)]
struct Target {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    id: String,
}

#[derive(Deserialize)]
struct Reply {
    id: u32,
    error: Option<Value>,
    result: Value,
}

#[derive(Deserialize)]
struct Event {
    method: String,
    params: Paused,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Paused {
    request_id: String,
    request: Request,
    response_status_code: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    method: String,
    post_data: String,
}

#[derive(Deserialize)]
struct Approval {
    request_id: String,
    source: String,
    approved: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResponseBody {
    body: String,
    base64_encoded: bool,
}

#[derive(Deserialize)]
struct Accepted {
    run_id: String,
}

// ChromeDriver's command endpoint does not deliver Fetch.requestPaused events.
// Attach to this fixture's existing page, never a system browser or profile.
struct Interceptor {
    socket: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    id: u32,
}

impl Interceptor {
    async fn attach(browser: &Browser<'_>, base: &str, project: Uuid) -> anyhow::Result<Self> {
        let info = std::fs::read_to_string(browser._profile.path().join("DevToolsActivePort"))?;
        let port = info
            .lines()
            .next()
            .context("missing DevTools port")?
            .parse::<u16>()?;
        let targets: Vec<Target> = browser
            .client
            .get(format!("http://127.0.0.1:{port}/json/list"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let url = format!("{base}/dioxus/workflows");
        let id = targets
            .into_iter()
            .find(|target| target.kind == "page" && target.url == url)
            .context("mounted workflows page not found")?
            .id;
        let (socket, _) =
            connect_async(format!("ws://127.0.0.1:{port}/devtools/page/{id}")).await?;
        let mut interceptor = Self { socket, id: 0 };
        interceptor.command("Fetch.enable", json!({"patterns": [{
            "urlPattern": format!("{base}/api/flow/{project}/runs"), "requestStage": "Response"
        }]})).await?;
        Ok(interceptor)
    }

    async fn receive<T: DeserializeOwned>(&mut self) -> anyhow::Result<T> {
        let frame = self
            .socket
            .next()
            .await
            .context("DevTools disconnected")??;
        Ok(serde_json::from_str(frame.to_text()?)?)
    }

    async fn command(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.id += 1;
        let message = json!({"id": self.id, "method": method, "params": params});
        self.socket
            .send(Message::Text(message.to_string().into()))
            .await?;
        let reply: Reply = self
            .receive()
            .await
            .with_context(|| format!("invalid DevTools reply to {method}"))?;
        anyhow::ensure!(
            reply.id == self.id && reply.error.is_none(),
            "unexpected DevTools reply to {method}"
        );
        Ok(reply.result)
    }

    async fn accepted(&mut self) -> anyhow::Result<(String, Uuid, Uuid)> {
        let event: Event = tokio::time::timeout(Duration::from_secs(20), self.receive()).await??;
        anyhow::ensure!(
            event.method == "Fetch.requestPaused",
            "expected paused start"
        );
        let paused = event.params;
        anyhow::ensure!(paused.request.method == "POST", "expected start POST");
        anyhow::ensure!(paused.response_status_code == 202, "start was not accepted");
        let post: Approval = serde_json::from_str(&paused.request.post_data)?;
        let request = Uuid::parse_str(&post.request_id)?;
        anyhow::ensure!(
            post.request_id == request.to_string(),
            "noncanonical request ID"
        );
        anyhow::ensure!(
            post.source == SOURCE && post.approved,
            "expected exact approved source"
        );
        let handle = paused.request_id;
        let result = self
            .command("Fetch.getResponseBody", json!({"requestId": handle}))
            .await?;
        let body: ResponseBody = serde_json::from_value(result)?;
        let response: Accepted = if body.base64_encoded {
            serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(body.body)?)?
        } else {
            serde_json::from_str(&body.body)?
        };
        let run = Uuid::parse_str(&response.run_id)?;
        Ok((handle, request, run))
    }
}

pub(super) async fn confirm_and_retry(
    browser: &Browser<'_>,
    base: &str,
    pool: &PgPool,
    project: Uuid,
) -> anyhow::Result<()> {
    let mut interceptor = Interceptor::attach(browser, base, project).await?;
    browser.click("#native-start-confirm").await?;
    let (handle, request, run) = interceptor.accepted().await.context("original start")?;
    // A separate PostgreSQL connection must see the commit before we lose the reply.
    assert_eq!(runs(pool).await?, vec![run]);
    interceptor
        .command(
            "Fetch.failRequest",
            json!({"requestId": handle, "errorReason": "ConnectionReset"}),
        )
        .await?;
    browser
        .visible_text(
            "#native-start-status",
            "Could not confirm whether the run was accepted",
        )
        .await?;
    browser.find("#native-start:disabled").await?;
    absent(browser, "#native-new-calculation").await?;
    browser.click("#native-start-retry").await?;
    browser
        .visible_text("#native-start-confirm", "Confirm start")
        .await?;
    browser.click("#native-start-confirm").await?;
    let (retry, retried_request, retried_run) =
        interceptor.accepted().await.context("explicit retry")?;
    assert_eq!(retried_request, request);
    assert_eq!(retried_run, run);
    assert_eq!(runs(pool).await?, vec![run]);
    interceptor
        .command("Fetch.continueRequest", json!({"requestId": retry}))
        .await?;
    interceptor.command("Fetch.disable", json!({})).await?;
    Ok(())
}
