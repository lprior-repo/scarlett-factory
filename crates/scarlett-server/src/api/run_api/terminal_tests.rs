use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Extension;
use axum::extract::ws::Message as WsMessage;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::from_fn;
use axum::response::{IntoResponse, Response};
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, SinkExt, StreamExt};
use scarlett_runtime::workspace::local_sandbox::LocalSandboxSpec;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tower::ServiceExt;
use uuid::Uuid;

use super::session::{Control, End, last_event, parse_control, reauthorize};
use super::{
    Access, DatabaseAccess, MAX_TERMINALS, RunSandbox, TerminalAccess, TerminalProject, Terminals,
    origin_allowed, preflight, router,
};
use jiff::ToSpan as _;

use crate::units::agent_controller::test_support::storage_at;
use crate::units::contract::{
    ApiPrincipal, CredentialKind, CredentialStore, NewCredential, PrincipalKind,
};
use crate::units::{DispatchRuntime, Original, contract};

type TestResult = Result<(), Box<dyn Error>>;
type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

const WAIT: Duration = Duration::from_secs(15);
const PROJECT: Uuid = Uuid::from_u128(1);
const OTHER_PROJECT: Uuid = Uuid::from_u128(2);
const RUN: Uuid = Uuid::from_u128(10);
const OTHER_RUN: Uuid = Uuid::from_u128(11);
const GONE_RUN: Uuid = Uuid::from_u128(12);
const REMOTE_RUN: Uuid = Uuid::from_u128(13);
const BROKEN_RUN: Uuid = Uuid::from_u128(14);

#[derive(Default)]
struct Runs {
    directories: HashMap<(Uuid, Uuid), String>,
    calls: Mutex<Vec<&'static str>>,
    revoked: Mutex<Vec<(Uuid, Uuid)>>,
}

impl Runs {
    fn record(&self, call: &'static str) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(call);
        }
    }

    fn take_calls(&self) -> Vec<&'static str> {
        self.calls
            .lock()
            .map(|mut calls| std::mem::take(&mut *calls))
            .unwrap_or_default()
    }

    fn sandbox(&self, project: Uuid, run: Uuid) -> RunSandbox {
        match (project, run) {
            (PROJECT, GONE_RUN) => RunSandbox::Missing,
            (PROJECT, REMOTE_RUN) => RunSandbox::Unsupported,
            key => self
                .directories
                .get(&key)
                .map_or(RunSandbox::UnknownRun, |directory| {
                    RunSandbox::Local(LocalSandboxSpec {
                        id: run.to_string(),
                        working_directory: directory.clone(),
                        timeout_ms: 1_000,
                        env: BTreeMap::from([("PS1".to_owned(), "$ ".to_owned())]),
                    })
                }),
        }
    }
}

impl TerminalAccess for Runs {
    fn project<'a>(&'a self, parts: &'a Parts) -> BoxFuture<'a, Result<TerminalProject, Response>> {
        self.record("project");
        let named = parts
            .headers
            .get("x-scarlett-project")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .or_else(|| {
                parts
                    .headers
                    .get(header::SEC_WEBSOCKET_PROTOCOL)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| {
                        value
                            .split(", ")
                            .find_map(|item| item.strip_prefix("scarlett.project."))
                            .map(str::to_owned)
                    })
            });
        let named = named.as_deref();
        let project = match named.map(Uuid::parse_str) {
            None => Err(StatusCode::BAD_REQUEST.into_response()),
            Some(Ok(project_id)) if [PROJECT, OTHER_PROJECT].contains(&project_id) => {
                Ok(TerminalProject {
                    org_id: "org".to_owned(),
                    project_id,
                    principal: ApiPrincipal::new(
                        "org",
                        "user",
                        vec![project_id],
                        None,
                        PrincipalKind::Local,
                    ),
                })
            }
            Some(_) => Err(StatusCode::NOT_FOUND.into_response()),
        };
        async move { project }.boxed()
    }

    fn run_sandbox<'a>(
        &'a self,
        project: &'a TerminalProject,
        run: Uuid,
    ) -> BoxFuture<'a, Result<RunSandbox, Response>> {
        self.record("run");
        let sandbox = self.sandbox(project.project_id, run);
        async move { Ok(sandbox) }.boxed()
    }

    fn still_authorized<'a>(
        &'a self,
        project: &'a TerminalProject,
        run: Uuid,
    ) -> BoxFuture<'a, Result<(), Response>> {
        self.record("reauthorize");
        let revoked = self
            .revoked
            .lock()
            .is_ok_and(|revoked| revoked.contains(&(project.project_id, run)));
        let allowed = self.sandbox(project.project_id, run);
        async move {
            if revoked {
                return Err(StatusCode::UNAUTHORIZED.into_response());
            }
            match allowed {
                RunSandbox::UnknownRun => Err(StatusCode::UNAUTHORIZED.into_response()),
                _ => Ok(()),
            }
        }
        .boxed()
    }
}

struct Server {
    address: SocketAddr,
    directory: tempfile::TempDir,
    runs: Arc<Runs>,
    terminals: Terminals,
    stop: watch::Sender<bool>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}

impl Server {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().to_string_lossy().into_owned();
        let runs = Arc::new(Runs {
            directories: HashMap::from([
                ((PROJECT, RUN), path.clone()),
                ((OTHER_PROJECT, OTHER_RUN), path),
                ((PROJECT, BROKEN_RUN), "/nonexistent/terminal".to_owned()),
            ]),
            calls: Mutex::default(),
            revoked: Mutex::default(),
        });
        let (stop, _) = watch::channel(false);
        let terminals = Terminals::new(stop.subscribe(), Some("/usr/bin:/bin".to_owned()));
        let app = router::<()>()
            .layer(from_fn(|req, next| async move {
                contract::dispatch(req, next).await
            }))
            .layer(Extension(Access(runs.clone())))
            .layer(Extension(terminals.clone()));
        let app = tower::ServiceBuilder::new()
            .map_request(|request: axum::http::Request<hyper::body::Incoming>| {
                request.map(axum::body::Body::new)
            })
            .service(app);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let mut stopped = stop.subscribe();
        let task = tokio::spawn(crate::http1_serve::serve(listener, app, async move {
            drop(stopped.wait_for(|stopped| *stopped).await);
        }));
        Ok(Self {
            address,
            directory,
            runs,
            terminals,
            stop,
            task,
        })
    }

    async fn dial(
        &self,
        run: &str,
        origin: Option<&str>,
        protocols: &'static str,
    ) -> Result<(Client, HeaderMap), SocketError> {
        let mut request =
            format!("ws://{}/api/v1/runs/{run}/terminal", self.address).into_client_request()?;
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert(header::ORIGIN, HeaderValue::from_str(origin)?);
        }
        request.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(protocols),
        );
        let (client, response) = connect_async(request).await?;
        Ok((client, response.headers().clone()))
    }

    async fn connect(&self, run: Uuid) -> Result<Client, SocketError> {
        let origin = format!("http://{}", self.address);
        self.dial(&run.to_string(), Some(&origin), OFFER)
            .await
            .map(|(client, _)| client)
    }

    async fn open(&self) -> Result<Client, Box<dyn Error>> {
        let mut client = self.connect(RUN).await?;
        assert_eq!(next_text(&mut client).await?, r#"{"type":"ready"}"#);
        Ok(client)
    }

    async fn refusal(
        &self,
        run: &str,
        origin: Option<&str>,
        protocols: &'static str,
    ) -> Result<(StatusCode, String), Box<dyn Error>> {
        match self.dial(run, origin, protocols).await {
            Err(SocketError::Http(response)) => {
                let body = response.body().clone().unwrap_or_default();
                Ok((response.status(), String::from_utf8(body)?))
            }
            Err(error) => Err(error.into()),
            Ok(_) => Err("the socket was accepted".into()),
        }
    }

    async fn written_pid(&self, name: &str) -> Result<i32, Box<dyn Error>> {
        let path = self.directory.path().join(name);
        eventually("a process id", || {
            std::fs::read_to_string(&path)
                .ok()
                .filter(|text| text.ends_with('\n'))
                .and_then(|text| text.trim().parse().ok())
        })
        .await
    }

    async fn shell_with_job(&self, client: &mut Client) -> Result<[i32; 2], Box<dyn Error>> {
        type_line(
            client,
            "(trap '' HUP TERM; exec sleep 300) & echo $! > job; echo $$ > shell\n",
        )
        .await?;
        let pids = [
            self.written_pid("shell").await?,
            self.written_pid("job").await?,
        ];
        assert!(pids.iter().all(|pid| running(*pid)));
        Ok(pids)
    }
}

const OFFER: &str = "scarlett.v1, scarlett.project.00000000-0000-0000-0000-000000000001";

async fn eventually<T>(
    what: &str,
    mut check: impl FnMut() -> Option<T>,
) -> Result<T, Box<dyn Error>> {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = check() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}").into());
        }
        sleep(Duration::from_millis(5)).await;
    }
}

fn running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, state)| !state.starts_with(['Z', 'X']))
    })
}

async fn all_dead(pids: &[i32]) -> TestResult {
    eventually("the processes to die", || {
        pids.iter().all(|pid| !running(*pid)).then_some(())
    })
    .await
}

async fn type_line(client: &mut Client, line: &str) -> TestResult {
    Ok(client
        .send(Message::Binary(line.as_bytes().to_vec().into()))
        .await?)
}

async fn control(client: &mut Client, text: &str) -> TestResult {
    Ok(client.send(Message::Text(text.into())).await?)
}

async fn next_frame(client: &mut Client) -> Result<Message, Box<dyn Error>> {
    loop {
        match timeout(WAIT, client.next())
            .await?
            .ok_or("socket ended")??
        {
            Message::Ping(_) | Message::Pong(_) => {}
            message => return Ok(message),
        }
    }
}

async fn next_text(client: &mut Client) -> Result<String, Box<dyn Error>> {
    output_then_text(client).await.map(|(_, text)| text)
}

async fn output_then_text(client: &mut Client) -> Result<(String, String), Box<dyn Error>> {
    let mut output = Vec::new();
    loop {
        match next_frame(client).await? {
            Message::Binary(bytes) => output.extend_from_slice(&bytes),
            Message::Text(text) => {
                return Ok((
                    String::from_utf8_lossy(&output).into_owned(),
                    text.to_string(),
                ));
            }
            other => return Err(format!("unexpected frame {other:?}").into()),
        }
    }
}

async fn read_until(client: &mut Client, wanted: &str) -> TestResult {
    let mut output = Vec::new();
    while !String::from_utf8_lossy(&output).contains(wanted) {
        match next_frame(client).await? {
            Message::Binary(bytes) => output.extend_from_slice(&bytes),
            other => return Err(format!("{other:?} before {wanted:?}").into()),
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn typing_runs_in_the_run_directory_and_resize_reaches_the_shell() -> TestResult {
    let server = Server::start().await?;
    let origin = format!("http://{}", server.address);
    let (mut client, headers) = server.dial(&RUN.to_string(), Some(&origin), OFFER).await?;
    assert_eq!(
        headers.get(header::SEC_WEBSOCKET_PROTOCOL),
        Some(&HeaderValue::from_static("scarlett.v1"))
    );
    assert_eq!(next_text(&mut client).await?, r#"{"type":"ready"}"#);
    type_line(&mut client, "echo \"<$((6 * 7))|$PWD>\"\n").await?;
    let expected = format!("<42|{}>", server.directory.path().canonicalize()?.display());
    read_until(&mut client, &expected).await?;
    type_line(&mut client, "stty size\n").await?;
    read_until(&mut client, "32 120").await?;
    control(&mut client, r#"{"type":"resize","cols":91,"rows":27}"#).await?;
    type_line(&mut client, "stty size\n").await?;
    read_until(&mut client, "27 91").await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_foreign_origin_is_refused_before_project_and_run_are_looked_up() -> TestResult {
    let server = Server::start().await?;
    for origin in ["http://evil.example", "http://127.0.0.1:1", "null"] {
        let (status, body) = server
            .refusal(&RUN.to_string(), Some(origin), "scarlett.v1")
            .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body)?,
            serde_json::json!({"errors": [{
                "status": "403",
                "title": "Forbidden",
                "detail": "WebSocket origin is not allowed.",
            }]})
        );
    }
    assert!(server.runs.take_calls().is_empty());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn project_then_run_are_checked_before_the_upgrade() -> TestResult {
    let server = Server::start().await?;
    let origin = format!("http://{}", server.address);
    let run = RUN.to_string();
    let other = OTHER_RUN.to_string();
    let unknown = "scarlett.v1, scarlett.project.00000000-0000-0000-0000-000000000009";
    for (run, offer, status, calls) in [
        (run.as_str(), "scarlett.v1", 400, &["project"][..]),
        (&run, unknown, 404, &["project"]),
        ("not-a-run", OFFER, 400, &["project"]),
        (&other, OFFER, 404, &["project", "run"]),
    ] {
        let (actual, body) = server.refusal(run, Some(&origin), offer).await?;
        assert_eq!(actual, status, "{run} {offer}: {body}");
        assert_eq!(server.runs.take_calls(), calls);
    }
    let mut client = server.open().await?;
    type_line(&mut client, "echo terminal-authorized\n").await?;
    read_until(&mut client, "terminal-authorized").await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sandboxes_without_a_terminal_answer_with_an_error_frame() -> TestResult {
    let server = Server::start().await?;
    for (run, message) in [
        (GONE_RUN, "Not Found"),
        (REMOTE_RUN, "Sandbox provider does not support terminals."),
        (BROKEN_RUN, "Failed to open sandbox terminal: "),
    ] {
        let mut client = server.connect(run).await?;
        let frame: serde_json::Value = serde_json::from_str(&next_text(&mut client).await?)?;
        assert_eq!(frame["type"], "error");
        assert!(
            frame["message"]
                .as_str()
                .is_some_and(|text| text.starts_with(message)),
            "{frame}"
        );
        assert!(matches!(next_frame(&mut client).await?, Message::Close(_)));
    }
    let mut client = server.open().await?;
    type_line(&mut client, "echo terminal-available\n").await?;
    read_until(&mut client, "terminal-available").await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn a_dropped_connection_leaves_no_process() -> TestResult {
    let server = Server::start().await?;
    let mut client = server.open().await?;
    let pids = server.shell_with_job(&mut client).await?;
    drop(client);
    all_dead(&pids).await
}

#[tokio::test(flavor = "current_thread")]
async fn bad_control_frames_keep_the_terminal_and_close_ends_it() -> TestResult {
    let server = Server::start().await?;
    let mut client = server.open().await?;
    let pids = server.shell_with_job(&mut client).await?;
    for (frame, message) in [
        ("nonsense", "Invalid terminal control message."),
        (
            r#"{"type":"resize","cols":0,"rows":5}"#,
            "Terminal resize dimensions must be greater than zero.",
        ),
        (&" ".repeat(4097), "Terminal control message is too large."),
    ] {
        control(&mut client, frame).await?;
        assert_eq!(
            next_text(&mut client).await?,
            format!(r#"{{"type":"error","message":"{message}"}}"#)
        );
    }
    type_line(&mut client, "echo still-$((1 + 1))\n").await?;
    read_until(&mut client, "still-2").await?;
    control(&mut client, r#"{"type":"close"}"#).await?;
    assert_eq!(next_text(&mut client).await?, r#"{"type":"closed"}"#);
    assert!(pids.iter().all(|pid| !running(*pid)));
    assert!(matches!(next_frame(&mut client).await?, Message::Close(_)));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn leaving_the_shell_sends_its_last_output_then_closed() -> TestResult {
    let server = Server::start().await?;
    let mut client = server.open().await?;
    let pids = server.shell_with_job(&mut client).await?;
    type_line(&mut client, "echo last-$((2 + 3)); exit\n").await?;
    let (output, text) = output_then_text(&mut client).await?;
    assert!(output.contains("last-5"), "{output:?}");
    assert_eq!(text, r#"{"type":"closed"}"#);
    assert!(pids.iter().all(|pid| !running(*pid)));
    assert!(matches!(next_frame(&mut client).await?, Message::Close(_)));
    Ok(())
}

fn bytes_written(pid: i32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/io"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("wchar: "))?
        .parse()
        .ok()
}

#[tokio::test(flavor = "current_thread")]
async fn a_client_that_stops_reading_stops_the_flood() -> TestResult {
    const LIMIT: u64 = 32 * 1024 * 1024;
    let server = Server::start().await?;
    let mut client = server.open().await?;
    type_line(
        &mut client,
        "sh -c 'echo $$ > flood; exec dd if=/dev/zero bs=16k status=none'\n",
    )
    .await?;
    let flood = server.written_pid("flood").await?;
    let mut last = 0;
    let mut steady = 0;
    let deadline = Instant::now() + WAIT;
    while steady < 5 {
        assert!(Instant::now() < deadline, "the flood never stopped");
        sleep(Duration::from_millis(100)).await;
        let written = bytes_written(flood).ok_or("the flood died")?;
        assert!(written < LIMIT, "{written} bytes were accepted");
        steady = if written > 16 * 1024 && written == last {
            steady + 1
        } else {
            0
        };
        last = written;
    }
    let mut read = 0;
    while read < last + 1024 * 1024 {
        match next_frame(&mut client).await? {
            Message::Binary(bytes) => read += bytes.len() as u64,
            other => return Err(format!("unexpected frame {other:?}").into()),
        }
    }
    assert!(bytes_written(flood).is_some_and(|written| written > last));
    sleep(Duration::from_millis(200)).await;
    drop(client);
    all_dead(&[flood]).await
}

#[tokio::test(flavor = "current_thread")]
async fn open_terminals_are_limited_and_closing_one_frees_its_place() -> TestResult {
    let server = Server::start().await?;
    let origin = format!("http://{}", server.address);
    let mut clients = Vec::new();
    for _ in 0..MAX_TERMINALS {
        clients.push(server.open().await?);
    }
    let run = RUN.to_string();
    let (status, _) = server.refusal(&run, Some(&origin), OFFER).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    clients.pop();
    let deadline = Instant::now() + WAIT;
    let mut replacement = loop {
        match server.connect(RUN).await {
            Ok(client) => break client,
            Err(_) => {
                assert!(Instant::now() < deadline, "the place was not freed");
                sleep(Duration::from_millis(20)).await;
            }
        }
    };
    assert_eq!(next_text(&mut replacement).await?, r#"{"type":"ready"}"#);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn stopping_the_server_ends_every_terminal() -> TestResult {
    let mut server = Server::start().await?;
    let mut client = server.open().await?;
    let mut second = server.open().await?;
    let pids = server.shell_with_job(&mut client).await?;
    server.stop.send_replace(true);
    assert_eq!(next_text(&mut client).await?, r#"{"type":"closed"}"#);
    assert_eq!(next_text(&mut second).await?, r#"{"type":"closed"}"#);
    drop(client);
    drop(second);
    timeout(WAIT, &mut server.task).await???;
    server.terminals.drain().await?;
    assert!(pids.iter().all(|pid| !running(*pid)));
    assert_eq!(
        server.terminals.reserve().map(drop).map_err(|r| r.status()),
        Err(StatusCode::SERVICE_UNAVAILABLE)
    );
    Ok(())
}

fn preflight_parts(
    run: &str,
    origin: Option<&str>,
    project: Option<Uuid>,
    runs: &Arc<Runs>,
) -> Result<Parts, Box<dyn Error>> {
    let mut request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(format!("/api/v1/runs/{run}/terminal?preflight"))
        .header(header::HOST, "localhost");
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    if let Some(project) = project {
        request = request.header("x-scarlett-project", project.to_string());
    }
    let (mut parts, _) = request.body(())?.into_parts();
    parts.extensions.insert(Access(runs.clone()));
    let (stop, _) = watch::channel(false);
    parts
        .extensions
        .insert(Terminals::new(stop.subscribe(), None));
    Ok(parts)
}

#[test]
fn ended_terminals_report_authorization_expiry_separately_from_a_normal_exit() {
    for (end, expected) in [
        (End::Closed, r#"{"type":"closed"}"#),
        (End::Exited, r#"{"type":"closed"}"#),
        (End::Unauthorized, r#"{"type":"unauthorized"}"#),
        (
            End::Failed("failed".to_owned()),
            r#"{"type":"error","message":"failed"}"#,
        ),
    ] {
        let Some(WsMessage::Text(text)) = last_event(&end) else {
            panic!("expected a final terminal frame");
        };
        assert_eq!(text.as_str(), expected);
    }
    assert!(last_event(&End::Gone).is_none());
}

#[tokio::test(start_paused = true)]
async fn revoked_authorization_ends_the_terminal_as_unauthorized() -> TestResult {
    let runs = Arc::new(Runs {
        directories: HashMap::from([((PROJECT, RUN), "/unused".to_owned())]),
        calls: Mutex::default(),
        revoked: Mutex::new(vec![(PROJECT, RUN)]),
    });
    let project = TerminalProject {
        org_id: "org".to_owned(),
        project_id: PROJECT,
        principal: ApiPrincipal::new("org", "user", vec![PROJECT], None, PrincipalKind::Local),
    };
    assert!(matches!(
        reauthorize(runs, project, RUN).await,
        End::Unauthorized
    ));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn production_reauthorization_detects_revocation_and_lost_membership() -> TestResult {
    let Some(lab) = crate::fresh_schema::tests::Lab::open("terminal_reauthorization").await? else {
        return Ok(());
    };
    let result = async {
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        let run = Uuid::new_v4();
        for id in [project, other_project] {
            sqlx::query(
                "INSERT INTO projects \
                 (id, org_id, created_by, name, created_at, updated_at) \
                 VALUES ($1, 'org', 'user', 'terminal', now(), now())",
            )
            .bind(id)
            .execute(&lab.pool)
            .await?;
        }
        sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, $2, $3)")
            .bind(vec![7_u8; 32])
            .bind("finish: done\nnodes:\n  done:\n    step: noop\n")
            .bind(vec![1_u8])
            .execute(&lab.pool)
            .await?;
        sqlx::query(
            "INSERT INTO flow.run \
             (run_id, shard, project_id, start_key, graph_digest, engine_version) \
             VALUES ($1, 0, $2, 'terminal-reauthorization', $3, 1)",
        )
        .bind(run)
        .bind(project.to_string())
        .bind(vec![7_u8; 32])
        .execute(&lab.pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs \
             (org, project_id, run_id, request_digest, title) \
             VALUES ('org', $1, $2, $3, 'terminal reauthorization')",
        )
        .bind(project.to_string())
        .bind(run)
        .bind(vec![8_u8; 32])
        .execute(&lab.pool)
        .await?;
        let credential = Uuid::new_v4();
        let token = format!("terminal-reauthorization-{credential}");
        CredentialStore::new(lab.pool.clone())
            .insert(NewCredential {
                id: credential,
                token: &token,
                kind: CredentialKind::Session,
                org_id: "org",
                user_id: "user",
                project_ids: &[project],
                default_project_id: None,
                run_id: None,
                sandbox_inventory: false,
                run_tools: false,
                expires_at: jiff::Timestamp::now().checked_add(1.hours())?,
                created_at: jiff::Timestamp::now(),
            })
            .await?;
        let access = DatabaseAccess::new(lab.pool.clone());
        let principal = CredentialStore::new(lab.pool.clone())
            .authenticate_session(&token, jiff::Timestamp::now())
            .await?;
        let terminal = TerminalProject {
            org_id: "org".to_owned(),
            project_id: project,
            principal,
        };
        access.still_authorized(&terminal, run).await.unwrap();
        sqlx::query("UPDATE scarlett_api_credentials SET project_ids = $2 WHERE id = $1")
            .bind(credential)
            .bind(vec![other_project])
            .execute(&lab.pool)
            .await?;
        assert_eq!(
            access
                .still_authorized(&terminal, run)
                .await
                .unwrap_err()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        sqlx::query("UPDATE scarlett_api_credentials SET project_ids = $2 WHERE id = $1")
            .bind(credential)
            .bind(vec![project])
            .execute(&lab.pool)
            .await?;
        access.still_authorized(&terminal, run).await.unwrap();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&lab.pool)
            .await?;
        assert_eq!(
            access
                .still_authorized(&terminal, run)
                .await
                .unwrap_err()
                .status(),
            StatusCode::NOT_FOUND
        );
        sqlx::query(
            "INSERT INTO projects \
             (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1, 'org', 'user', 'terminal', now(), now())",
        )
        .bind(project)
        .execute(&lab.pool)
        .await?;
        access.still_authorized(&terminal, run).await.unwrap();
        sqlx::query("UPDATE scarlett_api_credentials SET revoked_at = now() WHERE id = $1")
            .bind(credential)
            .execute(&lab.pool)
            .await?;
        assert_eq!(
            access
                .still_authorized(&terminal, run)
                .await
                .unwrap_err()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_runs WHERE run_id = $1)",
        )
        .bind(run)
        .fetch_one(&lab.pool)
        .await?;
        assert!(exists);
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}

#[tokio::test(flavor = "current_thread")]
async fn preflight_authorizes_without_upgrading_or_opening_a_shell() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().to_string_lossy().into_owned();
    let runs = Arc::new(Runs {
        directories: HashMap::from([
            ((PROJECT, RUN), path),
            (
                (PROJECT, BROKEN_RUN),
                directory
                    .path()
                    .join("missing")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ]),
        calls: Mutex::default(),
        revoked: Mutex::default(),
    });
    for (run, origin, project, status, calls) in [
        (
            RUN.to_string(),
            Some("http://localhost"),
            Some(PROJECT),
            StatusCode::NO_CONTENT,
            &["project", "run"][..],
        ),
        (
            GONE_RUN.to_string(),
            Some("http://localhost"),
            Some(PROJECT),
            StatusCode::CONFLICT,
            &["project", "run"],
        ),
        (
            REMOTE_RUN.to_string(),
            Some("http://localhost"),
            Some(PROJECT),
            StatusCode::NOT_IMPLEMENTED,
            &["project", "run"],
        ),
        (
            BROKEN_RUN.to_string(),
            Some("http://localhost"),
            Some(PROJECT),
            StatusCode::CONFLICT,
            &["project", "run"],
        ),
        (
            OTHER_RUN.to_string(),
            Some("http://localhost"),
            Some(PROJECT),
            StatusCode::NOT_FOUND,
            &["project", "run"],
        ),
        (
            "not-a-run".to_owned(),
            Some("http://localhost"),
            Some(PROJECT),
            StatusCode::BAD_REQUEST,
            &["project"],
        ),
        (
            RUN.to_string(),
            Some("http://localhost"),
            None,
            StatusCode::BAD_REQUEST,
            &["project"],
        ),
        (
            RUN.to_string(),
            Some("http://evil.example"),
            Some(PROJECT),
            StatusCode::FORBIDDEN,
            &[],
        ),
    ] {
        let mut parts = preflight_parts(&run, origin, project, &runs)?;
        let response = match super::admit(&run, &mut parts).await {
            Ok(response) | Err(response) => response,
        };
        assert_eq!(response.status(), status, "{run} {origin:?} {project:?}");
        assert_eq!(runs.take_calls(), calls, "{run}");
    }
    Ok(())
}

#[test]
fn preflight_is_an_exact_query_key() -> Result<(), Box<dyn Error>> {
    for (query, expected) in [
        (None, false),
        (Some(""), false),
        (Some("preflight"), true),
        (Some("preflight=1"), true),
        (Some("mode=full&preflight"), true),
        (Some("preflighted"), false),
        (Some("mode=preflight"), false),
    ] {
        let mut request = axum::http::Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET");
        request = match query {
            Some(query) => request.uri(format!("/api/v1/runs/{RUN}/terminal?{query}")),
            None => request.uri(format!("/api/v1/runs/{RUN}/terminal")),
        };
        let request = request.body(axum::body::Body::empty())?;
        assert_eq!(preflight(&request), expected, "{query:?}");
    }
    Ok(())
}

#[test]
fn origins_match_on_host_and_effective_port() {
    for (origin, host, allowed) in [
        (None, Some("a.test"), true),
        (Some("https://a.test"), Some("a.test"), true),
        (Some("https://a.test"), Some("a.test:443"), true),
        (Some("http://a.test:80"), Some("A.test"), true),
        (Some("http://[::1]:5"), Some("[::1]:5"), true),
        (Some("http://a.test"), Some("a.test:8080"), false),
        (Some("http://b.test"), Some("a.test"), false),
        (Some("http://a.test"), None, false),
        (Some("null"), Some("a.test"), false),
    ] {
        let mut headers = HeaderMap::new();
        for (name, value) in [(header::ORIGIN, origin), (header::HOST, host)] {
            if let Some(value) = value {
                headers.insert(name, HeaderValue::from_static(value));
            }
        }
        assert_eq!(origin_allowed(&headers), allowed, "{origin:?} {host:?}");
    }
    let mut twice = HeaderMap::new();
    twice.insert(header::HOST, HeaderValue::from_static("a.test"));
    twice.append(header::ORIGIN, HeaderValue::from_static("http://a.test"));
    twice.append(header::ORIGIN, HeaderValue::from_static("http://b.test"));
    assert!(!origin_allowed(&twice));
}

#[test]
fn control_frames_are_limited_by_length_including_valid_ones() {
    let close = r#"{"type":"close"}"#;
    let fits = format!("{close}{}", " ".repeat(4096 - close.len()));
    assert_eq!(parse_control(&fits), Ok(Control::Close));
    assert_eq!(
        parse_control(&format!("{fits} ")),
        Err("Terminal control message is too large.")
    );
    assert!(parse_control(r#"{"type":"resize","cols":70000,"rows":5}"#).is_err());
}

#[tokio::test(flavor = "current_thread")]
async fn the_mounted_server_routes_the_terminal_path() -> TestResult {
    let storage = storage_at("postgres://localhost/unused");
    let (stop, stopped) = watch::channel(false);
    let runtime = DispatchRuntime::new(storage.pool.clone(), stop.subscribe());
    let app = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        Original::Disabled,
        runtime,
    )
    .layer(Extension(Terminals::new(stopped, None)));
    for (origin, status, detail) in [
        (
            Some("http://evil.example"),
            StatusCode::FORBIDDEN,
            "WebSocket origin is not allowed.",
        ),
        (
            Some("http://localhost"),
            StatusCode::UNAUTHORIZED,
            "Authentication required.",
        ),
        (None, StatusCode::UNAUTHORIZED, "Authentication required."),
    ] {
        let mut request = axum::http::Request::builder()
            .extension(crate::connection_metadata::ConnectionMetadata::new(
                SocketAddr::from(([192, 0, 2, 10], 50000)),
                SocketAddr::from(([192, 0, 2, 20], 4111)),
            ))
            .uri(format!("/api/v1/runs/{RUN}/terminal"))
            .header(header::HOST, "localhost");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let request = request.body(axum::body::Body::empty())?;
        let response = app.clone().oneshot(request).await?;
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 4096).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(body["errors"][0]["detail"], detail);
    }
    Ok(())
}
