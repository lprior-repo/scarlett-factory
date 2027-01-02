use std::{path::{Path, PathBuf}, process::Stdio, sync::{Arc, Mutex}, time::Duration};

use anyhow::{Context as _, ensure};
use axum::{Json, Router, body::{Body, Bytes, to_bytes}, extract::{Request, State}, http::{Method, StatusCode, header}, response::{IntoResponse, Response}};
use base64::Engine as _;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt as _, process::Command, task::JoinHandle};
use uuid::Uuid;

pub(super) const SLUG: &str = "octo/journey";
pub(super) const TOKEN: &str = "browser-journey-token";
pub(super) const INSTALLATION: u64 = 7101;
pub(super) const REPOSITORY: u64 = 9901;
pub(super) const ISSUE: u64 = 731;
pub(super) const PULL: u64 = 4;
pub(super) const TITLE: &str = "Show the signed issue on the board";
pub(super) const MESSAGE: &str = "Name the dashboard metric";
const GIT_PREFIX: &str = "/octo/journey.git";
const MAX_REQUESTS: usize = 256;

type Result<T> = anyhow::Result<T>;

pub(super) struct Github {
    shared: Arc<Shared>,
    task: JoinHandle<std::io::Result<()>>,
}

struct Shared {
    base: String,
    root: tempfile::TempDir,
    basic: String,
    fixture: Mutex<Fixture>,
}

#[derive(Default)]
struct Fixture {
    candidate: Option<Candidate>,
    pull_opened: bool,
    merged: Option<String>,
    closed: bool,
    requests: Vec<(Method, String, StatusCode)>,
}

#[derive(Clone)]
struct Candidate {
    binding: Option<Uuid>,
    card: Uuid,
    branch: String,
}

impl Drop for Github {
    fn drop(&mut self) { self.task.abort(); }
}

impl Github {
    pub async fn start() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let exec = git(root.path(), &["--exec-path"]).context("git must be installed")?;
        anyhow::ensure!(Path::new(&exec).join("git-http-backend").is_file(), "git-http-backend is missing from {exec}");
        std::fs::create_dir(root.path().join("octo"))?;
        git(root.path(), &["init", "--quiet", "--bare", "--initial-branch=main", "octo/journey.git"])?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let shared = Arc::new(Shared {
            base: format!("http://{}", listener.local_addr()?),
            root,
            basic: format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{TOKEN}"))),
            fixture: Mutex::new(Fixture::default()),
        });
        let app = Router::new().fallback(exchange).with_state(Arc::clone(&shared));
        let task = tokio::spawn(async move {
            let result = axum::serve(listener, app).await;
            if let Err(error) = &result {
                eprintln!("serve loopback GitHub: {error}");
            }
            result
        });
        Ok(Self { shared, task })
    }

    pub fn base(&self) -> &str { &self.shared.base }
    pub fn remote(&self) -> String { format!("{}{GIT_PREFIX}", self.base()) }
    pub fn pull_url(&self) -> String { self.shared.pull_url() }
    pub fn bare(&self) -> PathBuf { self.shared.root.path().join(&GIT_PREFIX[1..]) }

    pub fn expect_candidate(&self, card: Uuid, branch: String) -> Result<()> {
        let mut state = self.shared.lock()?;
        anyhow::ensure!(state.candidate.is_none(), "candidate already configured");
        state.candidate = Some(Candidate { binding: None, card, branch });
        Ok(())
    }

    pub fn bind_publication(&self, binding: Uuid) -> Result<()> {
        let mut state = self.shared.lock()?;
        let candidate = state.candidate.as_mut().context("no candidate configured")?;
        ensure!(candidate.binding.is_none(), "publication already bound");
        candidate.binding = Some(binding);
        Ok(())
    }

    pub fn head(&self) -> Result<String> {
        let state = self.shared.lock()?;
        anyhow::ensure!(state.pull_opened, "GitHub has not opened the published candidate");
        self.shared.head(state.candidate.as_ref().context("no candidate configured")?)
    }

    pub fn move_head(&self) -> Result<String> {
        let state = self.shared.lock()?;
        let candidate = state.candidate.as_ref().context("no candidate configured")?;
        let head = self.shared.head(candidate)?;
        let bare = self.bare();
        let tree = git(&bare, &["rev-parse", &format!("{head}^{{tree}}")])?;
        let next = git(&bare, &["-c", "user.name=Contributor", "-c", "user.email=contributor@example.test",
            "commit-tree", &tree, "-p", &head, "-m", "Advance candidate head after confirmation opened"])?;
        git(&bare, &["update-ref", &format!("refs/heads/{}", candidate.branch), &next, &head])?;
        Ok(next)
    }

    pub fn assert_not_merged(&self) -> Result<()> {
        let state = self.shared.lock()?;
        anyhow::ensure!(state.merged.is_none() && !state.closed, "the stale confirmation mutated the provider");
        Ok(())
    }

    pub fn assert_closed(&self, head: &str) -> Result<()> {
        let state = self.shared.lock()?;
        anyhow::ensure!(state.merged.as_deref() == Some(head) && state.closed, "provider did not merge {head} and close the issue");
        assert_eq!(git(&self.bare(), &["rev-parse", "refs/heads/main"])?, head);
        let writes: Vec<_> = state.requests.iter().filter(|(method, path, status)| *method != Method::GET && !path.starts_with(GIT_PREFIX) && status.is_success())
            .map(|(method, path, _)| (method.as_str(), path.as_str())).collect();
        assert_eq!(writes.iter().filter(|(_, path)| path.ends_with("/merge")).count(), 1, "{writes:?}");
        assert_eq!(writes.last(), Some(&("PATCH", "/repositories/9901/issues/731")));
        Ok(())
    }
}

impl Shared {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Fixture>> {
        self.fixture.lock().map_err(|_| anyhow::anyhow!("GitHub fixture lock poisoned"))
    }

    fn pull_url(&self) -> String { format!("{}/{SLUG}/pull/{PULL}", self.base) }

    fn head(&self, candidate: &Candidate) -> Result<String> {
        git(&self.root.path().join(&GIT_PREFIX[1..]), &["rev-parse", "--verify", &format!("refs/heads/{}", candidate.branch)])
    }
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git").current_dir(dir).env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null").args(args).output().context("git is required")?;
    anyhow::ensure!(output.status.success(), "git {} failed: {}", args.first().copied().unwrap_or_default(), String::from_utf8_lossy(&output.stderr));
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

async fn exchange(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    let result = if path.starts_with("/octo/journey.git/") {
        git_exchange(&shared, &parts, body).await.unwrap_or_else(IntoResponse::into_response)
    } else if parts.method == Method::GET && path == format!("/{SLUG}/pull/{PULL}") {
        browser_pull(&shared)
    } else {
        api_exchange(&shared, &parts, body).await.unwrap_or_else(IntoResponse::into_response)
    };
    let Ok(mut state) = shared.lock() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    if state.requests.len() >= MAX_REQUESTS { return StatusCode::TOO_MANY_REQUESTS.into_response(); }
    state.requests.push((parts.method, parts.uri.to_string(), result.status()));
    result
}

fn h<'a>(parts: &'a axum::http::request::Parts, name: header::HeaderName) -> &'a str {
    parts.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

async fn git_exchange(shared: &Shared, parts: &axum::http::request::Parts, body: Body) -> std::result::Result<Response, StatusCode> {
    if h(parts, header::AUTHORIZATION) != shared.basic {
        return Ok((StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Basic realm=loopback")]).into_response());
    }
    let query = parts.uri.query().unwrap_or_default();
    let path = parts.uri.path();
    match (&parts.method, path.strip_prefix(GIT_PREFIX), query) {
        (&Method::GET, Some("/info/refs"), "service=git-upload-pack" | "service=git-receive-pack") |
        (&Method::POST, Some("/git-upload-pack" | "/git-receive-pack"), "") => {}
        _ => return Err(StatusCode::NOT_FOUND),
    }
    let bytes = to_bytes(body, 4 * 1024 * 1024).await.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let mut child = Command::new("git").arg("http-backend").current_dir(shared.root.path())
        .env("GIT_PROJECT_ROOT", shared.root.path()).env("PATH_INFO", path)
        .env("REQUEST_METHOD", parts.method.as_str()).env("QUERY_STRING", query)
        .env("REMOTE_USER", "loopback").env("GIT_HTTP_EXPORT_ALL", "1")
        .env("CONTENT_TYPE", h(parts, header::CONTENT_TYPE)).env("CONTENT_LENGTH", bytes.len().to_string())
        .env("GIT_PROTOCOL", h(parts, header::HeaderName::from_static("git-protocol")))
        .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true)
        .spawn().map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut stdin = child.stdin.take().ok_or(StatusCode::BAD_GATEWAY)?;
    let send = async move { stdin.write_all(&bytes).await?; stdin.shutdown().await };
    let (output, sent) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(child.wait_with_output(), send) })
        .await.map_err(|_| StatusCode::GATEWAY_TIMEOUT)?;
    let output = output.map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !output.status.success() || sent.is_err() { return Err(StatusCode::BAD_GATEWAY); }
    cgi_response(output.stdout.into()).context("invalid git http-backend response").map_err(|_| StatusCode::BAD_GATEWAY)
}

fn cgi_response(bytes: Bytes) -> Option<Response> {
    let split = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
    let mut response = Response::new(Body::from(bytes.slice(split + 4..)));
    for line in std::str::from_utf8(&bytes[..split]).ok()?.lines() {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("Status") {
            *response.status_mut() = value.split_ascii_whitespace().next()?.parse().ok()?;
        } else {
            response.headers_mut().append(header::HeaderName::from_bytes(name.as_bytes()).ok()?, value.trim().parse().ok()?);
        }
    }
    Some(response)
}

async fn api_exchange(shared: &Shared, parts: &axum::http::request::Parts, body: Body) -> std::result::Result<Response, StatusCode> {
    if h(parts, header::AUTHORIZATION) != format!("Bearer {TOKEN}") {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if h(parts, header::ACCEPT) != "application/vnd.github+json" { return Err(StatusCode::NOT_ACCEPTABLE); }
    let bytes = to_bytes(body, 8192).await.map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let uri = parts.uri.path_and_query().map_or("/", |uri| uri.as_str());
    let mut state = shared.lock().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if parts.method == Method::GET && bytes.is_empty() {
        return read_provider(shared, &state, uri).map(|data| Json(data).into_response()).ok_or(StatusCode::NOT_FOUND);
    }
    let key = h(parts, header::HeaderName::from_static("idempotency-key"));
    let payload = serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    write_provider(shared, &mut state, &parts.method, uri, key, &payload).map(|data| Json(data).into_response())
}

fn read_provider(shared: &Shared, state: &Fixture, path: &str) -> Option<Value> {
    let repo = || json!({"id":REPOSITORY,"full_name":SLUG,"name":"journey","owner":{"login":"octo"},"private":true,"default_branch":"main","permissions":{"push":true},"clone_url":format!("{}{GIT_PREFIX}",shared.base)});
    match path {
        "/user" => return Some(json!({"id":INSTALLATION,"login":"octo"})),
        "/user/repos?per_page=100&affiliation=owner%2Ccollaborator%2Corganization_member&sort=pushed&page=1" => return Some(json!([repo()])),
        "/repos/octo/journey" | "/repositories/9901" => return Some(repo()),
        "/repositories/9901/issues/731" | "/repos/octo/journey/issues/731" => return Some(issue(shared, state.closed)),
        "/repos/octo/journey/issues?state=open&per_page=30&page=1" => return Some(if state.closed { json!([]) } else { json!([issue(shared, false)]) }),
        "/repos/octo/journey/pulls?state=open&per_page=30&page=1" if !state.pull_opened || state.merged.is_some() => return Some(json!([])),
        _ => {}
    }
    let candidate = state.candidate.as_ref().filter(|_| state.pull_opened)?;
    let head = shared.head(candidate).ok()?;
    if matches!(path, "/repositories/9901/pulls/4" | "/repos/octo/journey/pulls/4") {
        Some(pull(shared, candidate, &head, state.merged.is_some()))
    } else if path.starts_with("/repos/octo/journey/pulls?") {
        Some(json!([pull(shared, candidate, &head, state.merged.is_some())]))
    } else if path == format!("/repositories/{REPOSITORY}/commits/{head}/status?per_page=1") {
        Some(json!({"state":"success","total_count":1}))
    } else if path == format!("/repositories/{REPOSITORY}/commits/{head}/check-runs?filter=latest&per_page=100") {
        Some(json!({"total_count":1,"check_runs":[{"status":"completed","conclusion":"success"}]}))
    } else { None }
}

fn write_provider(shared: &Shared, state: &mut Fixture, method: &Method, path: &str, key: &str, body: &Value) -> std::result::Result<Value, StatusCode> {
    let candidate = state.candidate.as_ref().ok_or(StatusCode::CONFLICT)?;
    let head = shared.head(candidate).map_err(|_| StatusCode::CONFLICT)?;
    let bound = candidate.binding.is_some_and(|binding| key == binding.to_string());
    match (method, path) {
        (&Method::POST, "/repos/octo/journey/pulls") if key.is_empty() && !state.pull_opened => {
            let expected = json!({"title":MESSAGE,"head":candidate.branch,"base":"main",
                "body":format!("Opened by Scarlett for card {}. The independent verifier ran this change's tests before it was pushed.", candidate.card)});
            if *body != expected { return Err(StatusCode::BAD_REQUEST); }
            state.pull_opened = true;
            Ok(pull(shared, candidate, &head, false))
        }
        (&Method::POST, "/repos/octo/journey/pulls/4/reviews") if state.pull_opened && state.merged.is_none() => {
            if body["commit_id"] != head { return Err(StatusCode::CONFLICT); }
            Ok(json!({"id":81,"commit_id":head,"state":"APPROVED","html_url":format!("{}#pullrequestreview-81",shared.pull_url())}))
        }
        (&Method::PUT, "/repositories/9901/pulls/4/merge") if bound && state.pull_opened && state.merged.is_none() => {
            if *body != json!({"sha":head,"merge_method":"merge"}) { return Err(StatusCode::CONFLICT); }
            let bare = shared.root.path().join(&GIT_PREFIX[1..]);
            git(&bare, &["merge-base", "--is-ancestor", "refs/heads/main", &head]).map_err(|_| StatusCode::CONFLICT)?;
            git(&bare, &["update-ref", "refs/heads/main", &head]).map_err(|_| StatusCode::CONFLICT)?;
            state.merged = Some(head.clone());
            Ok(json!({"merged":true,"sha":head}))
        }
        (&Method::PATCH, "/repositories/9901/issues/731") if bound && state.merged.is_some() && !state.closed => {
            if *body != json!({"state":"closed","state_reason":"completed"}) { return Err(StatusCode::BAD_REQUEST); }
            state.closed = true;
            Ok(issue(shared, true))
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

fn pull(shared: &Shared, candidate: &Candidate, head: &str, merged: bool) -> Value {
    json!({"number":PULL,"title":MESSAGE,"base":{"ref":"main","repo":{"id":REPOSITORY}},
        "head":{"ref":candidate.branch,"sha":head},"state":if merged {"closed"} else {"open"},
        "draft":false,"merged":merged,"mergeable":true,"html_url":shared.pull_url()})
}

fn issue(shared: &Shared, closed: bool) -> Value {
    json!({"number":ISSUE,"state":if closed {"closed"} else {"open"},"title":TITLE,
        "html_url":format!("{}/{SLUG}/issues/{ISSUE}", shared.base),"body":"Rename the sample metric from requests to requests_total.","created_at":"2026-12-01T01:00:00Z","updated_at":"2026-12-01T02:00:00Z",
        "user":{"login":"fixture-reporter","type":"User"},"labels":[{"name":"bug"}]})
}

fn browser_pull(shared: &Shared) -> Response {
    let Ok(state) = shared.lock() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let Some(candidate) = state.candidate.as_ref().filter(|_| state.pull_opened) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(head) = shared.head(candidate) else { return StatusCode::NOT_FOUND.into_response() };
    axum::response::Html(format!("<!doctype html><title>Pull request #{PULL}</title><h1>{MESSAGE}</h1><p>Head: {head}</p>")).into_response()
}
