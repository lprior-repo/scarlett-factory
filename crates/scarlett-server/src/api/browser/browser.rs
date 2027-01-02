use super::contract::agent_api::stored_scope::StoredScope;
use axum::http::Extensions;
use futures_util::{SinkExt, StreamExt};
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    process::{Child, Command},
    sync::{Mutex, watch},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message as CdpMessage,
};
#[path = "browser/routes.rs"]
mod routes;
#[path = "browser/tickets.rs"]
mod tickets;
#[path = "browser/viewer.rs"]
mod viewer;
pub(super) use routes::{close, session, stream, stream_scope, ticket, ticketed_stream};
#[cfg(not(test))]
const START_TIMEOUT: Duration = Duration::from_secs(8);
#[cfg(test)]
const START_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BROWSER_SESSIONS: usize = 16;
const AGENT: &str = "code-agent";
const TOOLS: [(&str, &str); 5] = [
    (
        "browser_goto",
        "Navigate the browser to an HTTP or HTTPS URL.",
    ),
    ("browser_back", "Go back one page in the browser history."),
    (
        "browser_snapshot",
        "Read the current page's accessibility tree.",
    ),
    (
        "browser_screenshot",
        "Capture the current viewport as a base64 JPEG.",
    ),
    (
        "browser_close",
        "Close the current browser and its isolated profile.",
    ),
];
pub(super) fn tool_name(name: &str) -> Option<&'static str> {
    TOOLS.iter().find(|(id, _)| *id == name).map(|item| item.0)
}
pub(super) fn runtime<'a>(extensions: &'a Extensions, agent: &str) -> Option<&'a Arc<Runtime>> {
    if agent != AGENT {
        return None;
    }
    extensions.get()
}
fn descriptor(id: &str, description: &str) -> Value {
    let mut schema = json!({"type":"object","properties":{},"additionalProperties":false});
    if id == "browser_goto" {
        schema["properties"] = json!({"url":{"type":"string","format":"uri"}});
        schema["required"] = json!(["url"]);
    }
    json!({"id":id,"description":description,"inputSchema":json!({"json":schema}).to_string()})
}
pub(super) fn definition(ext: &Extensions, agent: &str, id: &str) -> Option<Value> {
    runtime(ext, agent)?;
    TOOLS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, description)| descriptor(id, description))
}
pub(super) fn enabled(config: &Value) -> bool {
    config == true || config.as_object().is_some_and(|object| object.len() == 1 && config["enabled"] == true)
}

pub(super) fn add_stored_tools(value: &mut Value) {
    if !value["tools"].is_object() {
        value["tools"] = json!({});
    }
    if let Some(tools) = value["tools"].as_object_mut() {
        for (id, description) in TOOLS {
            tools.insert(id.into(), descriptor(id, description));
        }
    }
}

pub(super) fn add_tools(ext: &Extensions, agent: &str, value: &mut Value) {
    if runtime(ext, agent).is_some()
        && let Some(tools) = value.get_mut("tools").and_then(Value::as_object_mut)
    {
        for (id, description) in TOOLS {
            tools.insert(id.into(), descriptor(id, description));
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct BrowserScope {
    org_id: String,
    project_id: uuid::Uuid,
    user_id: String,
    agent_id: String,
    thread_id: Option<String>,
}
impl BrowserScope {
    fn new(auth: &StoredScope, agent: &str, thread: Option<&str>) -> Self {
        Self {
            org_id: auth.org_id().to_owned(),
            project_id: auth.project_id(),
            user_id: auth.user_id().to_owned(),
            agent_id: agent.into(),
            thread_id: thread.map(str::to_owned),
        }
    }
}
pub(crate) struct Runtime {
    executable: PathBuf,
    headless: bool,
    viewport: (u32, u32),
    shared: bool,
    sessions: Mutex<HashMap<BrowserScope, Arc<BrowserSession>>>,
    launch_gate: Mutex<()>,
    tickets: Mutex<tickets::Tickets>,
    viewers: Arc<tokio::sync::Semaphore>,
}
struct BrowserSession {
    child: Mutex<Child>,
    _profile: tempfile::TempDir,
    target_ws: String,
    cast: Mutex<Weak<viewer::Cast>>,
    closed: watch::Sender<bool>,
}
#[derive(Clone)]
pub(super) struct Tools {
    runtime: Arc<Runtime>,
    scope: BrowserScope,
}
impl Runtime {
    pub(crate) fn configured(config: &Value) -> Option<Arc<Self>> {
        if config["enabled"] != true
            || config["cdpUrl"].is_string()
            || config["profile"].is_string()
            || config["stagehand"]["env"] == "BROWSERBASE"
        {
            return None;
        }
        let size = |key: &str, default: u64| {
            config["viewport"][key]
                .as_u64()
                .unwrap_or(default)
                .clamp(100, 4096) as u32
        };
        Some(Arc::new(Self {
            executable: config["executablePath"]
                .as_str()
                .unwrap_or("chromium")
                .into(),
            headless: config["headless"] == true,
            viewport: (size("width", 1280), size("height", 720)),
            shared: config["scope"] == "shared",
            sessions: Mutex::default(),
            launch_gate: Mutex::default(),
            tickets: Mutex::default(),
            viewers: Arc::new(tokio::sync::Semaphore::new(64)),
        }))
    }
    #[cfg(test)]
    pub(in crate::units) async fn expire_ticket(&self, ticket: &str) {
        self.tickets.lock().await.expire(ticket);
    }

    fn session_key(&self, mut scope: BrowserScope) -> BrowserScope {
        if self.shared {
            scope.thread_id = None;
        }
        scope
    }
    pub(super) fn tools(self: &Arc<Self>, auth: &StoredScope, agent: &str, thread: Option<&str>) -> Tools {
        Tools {
            runtime: self.clone(),
            scope: self.session_key(BrowserScope::new(auth, agent, thread)),
        }
    }
    async fn lookup(&self, scope: &BrowserScope) -> Option<Arc<BrowserSession>> {
        let mut map = self.sessions.lock().await;
        let session = map.get(scope)?;
        if !matches!(session.child.lock().await.try_wait(), Ok(None)) {
            if let Some(stale) = map.remove(scope) {
                stale.closed.send_replace(true);
            }
            return None;
        }
        Some(session.clone())
    }
    async fn open(&self, scope: &BrowserScope) -> Result<Arc<BrowserSession>, String> {
        let _guard = self.launch_gate.lock().await;
        if let Some(session) = self.lookup(scope).await {
            return Ok(session);
        }
        if self.sessions.lock().await.len() >= MAX_BROWSER_SESSIONS {
            return Err("Browser session capacity reached".into());
        }
        let session = Arc::new(self.launch_owned().await?);
        self.sessions
            .lock()
            .await
            .insert(scope.clone(), session.clone());
        Ok(session)
    }
    async fn close(&self, scope: &BrowserScope) -> Result<bool, String> {
        let _guard = self.launch_gate.lock().await;
        let removed = {
            let mut map = self.sessions.lock().await;
            map.extract_if(|key, _| {
                key.org_id == scope.org_id
                    && key.project_id == scope.project_id
                    && key.user_id == scope.user_id
                    && key.agent_id == scope.agent_id
                    && (scope.thread_id.is_none() || scope.thread_id == key.thread_id)
            })
            .map(|(_, session)| session)
            .collect::<Vec<_>>()
        };
        for session in &removed {
            session.closed.send_replace(true);
            let mut child = session.child.lock().await;
            if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                child.kill().await.map_err(|e| e.to_string())?;
            }
        }
        Ok(!removed.is_empty())
    }

    #[cfg(test)]
    async fn insert_test_session(
        &self,
        auth: &StoredScope,
        thread: Option<&str>,
    ) -> Result<(), String> {
        let profile = tempfile::tempdir().map_err(|error| error.to_string())?;
        let child = Command::new("sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| error.to_string())?;
        let session = Arc::new(BrowserSession {
            child: Mutex::new(child),
            _profile: profile,
            target_ws: "ws://127.0.0.1:1/unused".into(),
            cast: Mutex::new(Weak::new()),
            closed: watch::channel(false).0,
        });
        let scope = self.session_key(BrowserScope::new(auth, AGENT, thread));
        self.sessions.lock().await.insert(scope, session);
        Ok(())
    }
    async fn launch_owned(&self) -> Result<BrowserSession, String> {
        let profile = tempfile::tempdir()
            .map_err(|error| format!("Could not create isolated browser profile: {error}"))?;
        let mut command = Command::new(&self.executable);
        if self.headless {
            command.arg("--headless=new");
        }
        let mut child = command
            .arg(format!(
                "--window-size={},{}",
                self.viewport.0, self.viewport.1
            ))
            .arg("--disable-background-networking")
            .arg("--disable-sync")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--remote-debugging-address=127.0.0.1")
            .arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("Could not launch configured browser: {error}"))?;
        let endpoint_file = profile.path().join("DevToolsActivePort");
        let deadline = tokio::time::Instant::now() + START_TIMEOUT;
        let cdp_base = loop {
            if let Ok(contents) = tokio::fs::read_to_string(&endpoint_file).await
                && let Some(port) = contents
                    .lines()
                    .next()
                    .and_then(|line| line.parse::<u16>().ok())
            {
                break format!("http://127.0.0.1:{port}");
            }
            if child
                .try_wait()
                .map_err(|error| error.to_string())?
                .is_some()
            {
                return Err("Configured browser exited before DevTools startup".into());
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.kill().await;
                return Err("Timed out waiting for owned browser DevTools endpoint".into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let client = reqwest::Client::builder()
            .timeout(START_TIMEOUT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        let page = match client
            .put(format!("{cdp_base}/json/new?about:blank"))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
        {
            Ok(response) => match response.json::<Value>().await {
                Ok(page) => page,
                Err(error) => {
                    let _ = child.kill().await;
                    return Err(error.to_string());
                }
            },
            Err(error) => {
                let _ = child.kill().await;
                return Err(error.to_string());
            }
        };
        let target_ws = match owned_ws_target(page["webSocketDebuggerUrl"].as_str(), &cdp_base) {
            Ok(target) => target,
            Err(error) => {
                let _ = child.kill().await;
                return Err(error);
            }
        };
        Ok(BrowserSession {
            child: Mutex::new(child),
            _profile: profile,
            target_ws,
            cast: Mutex::default(),
            closed: watch::channel(false).0,
        })
    }
}
type Cdp = WebSocketStream<MaybeTlsStream<TcpStream>>;
impl BrowserSession {
    async fn connect(&self) -> Result<Cdp, String> {
        timeout(START_TIMEOUT, connect_async(&self.target_ws))
            .await
            .map_err(|_| "Browser connection timed out")?
            .map(|(ws, _)| ws)
            .map_err(|e| e.to_string())
    }
}
fn owned_ws_target(raw: Option<&str>, cdp_base: &str) -> Result<String, String> {
    let raw = raw.ok_or("Owned browser omitted its DevTools WebSocket URL")?;
    let target = url::Url::parse(raw).map_err(|_| "Invalid DevTools target URL")?;
    let base = url::Url::parse(cdp_base).map_err(|_| "Invalid owned browser endpoint")?;
    let local_target = target.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    });
    if target.scheme() != "ws"
        || target.username() != ""
        || target.password().is_some()
        || !local_target
        || target.port() != base.port()
        || !target.path().starts_with("/devtools/page/")
    {
        return Err("Refusing a DevTools target outside the owned browser process".into());
    }
    Ok(raw.to_owned())
}

async fn cdp_command(
    socket: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    socket
        .send(CdpMessage::Text(
            json!({"id":id,"method":method,"params":params})
                .to_string()
                .into(),
        ))
        .await
        .map_err(|error| error.to_string())?;
    tokio::time::timeout(START_TIMEOUT, async {
        loop {
            let message = socket
                .next()
                .await
                .ok_or("Owned browser DevTools connection closed")?
                .map_err(|error| error.to_string())?;
            if let CdpMessage::Text(text) = message {
                let mut response: Value =
                    serde_json::from_str(&text).map_err(|_| "Invalid DevTools response")?;
                if response["id"] == id {
                    if let Some(result) = response.get_mut("result") {
                        return Ok(result.take());
                    }
                    return Err(response["error"].to_string());
                }
            }
        }
    })
    .await
    .map_err(|_| "Timed out waiting for owned browser DevTools response")?
}
impl Tools {
    pub(super) async fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        if !self.runtime.shared && self.scope.thread_id.as_deref().is_none_or(str::is_empty) {
            return Err("Browser tools require a threadId".into());
        }
        if name == "browser_close" {
            return Ok(json!({"closed":self.runtime.close(&self.scope).await?}));
        }
        if name == "browser_goto" {
            let url = url::Url::parse(args["url"].as_str().ok_or("browser_goto requires a URL")?)
                .map_err(|_| "Invalid browser URL")?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err("Expected an HTTP or HTTPS URL without credentials".into());
            }
            let session = self.runtime.open(&self.scope).await?;
            let mut socket = session.connect().await?;
            let result =
                cdp_command(&mut socket, 1, "Page.navigate", json!({"url":url.as_str()})).await?;
            if let Some(error) = result["errorText"].as_str() {
                return Err(error.into());
            }
            return Ok(json!({"url":url.as_str()}));
        }
        let session = self
            .runtime
            .lookup(&self.scope)
            .await
            .ok_or("No active browser session")?;
        let mut socket = session.connect().await?;
        match name {
            "browser_back" => {
                let history =
                    cdp_command(&mut socket, 1, "Page.getNavigationHistory", json!({})).await?;
                let prev = history["currentIndex"]
                    .as_u64()
                    .and_then(|i| i.checked_sub(1))
                    .ok_or("No previous page")?;
                let entry = &history["entries"][prev as usize];
                cdp_command(
                    &mut socket,
                    2,
                    "Page.navigateToHistoryEntry",
                    json!({"entryId":entry["id"]}),
                )
                .await?;
                Ok(json!({"url":entry["url"]}))
            }
            "browser_snapshot" => {
                cdp_command(
                    &mut socket,
                    1,
                    "Accessibility.getFullAXTree",
                    json!({"depth":12}),
                )
                .await
            }
            "browser_screenshot" => {
                cdp_command(
                    &mut socket,
                    1,
                    "Page.captureScreenshot",
                    json!({"format":"jpeg","quality":80}),
                )
                .await
            }
            _ => Err("Unknown browser tool".into()),
        }
    }
}
