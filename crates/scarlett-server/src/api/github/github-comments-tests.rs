use crate::units::github_collaborator::GithubTokenAuth;
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::WriteAccess;

/// Minimal loopback HTTP server: routes `(method, path)` to a canned response,
/// recording every request line for assertions.
struct Fixture {
    addr: std::net::SocketAddr,
    requests: Arc<std::sync::Mutex<Vec<String>>>,
    auth: GithubTokenAuth,
}

impl Fixture {
    fn start(
        routes: Arc<dyn Fn(&str, &str) -> (u16, String) + Send + Sync>,
    ) -> tokio::task::JoinHandle<std::io::Result<Fixture>> {
        tokio::spawn(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let requests: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
            let served = requests.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let served = served.clone();
                    let route = routes.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        loop {
                            let mut chunk = [0u8; 4096];
                            match socket.read(&mut chunk).await {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    buf.extend_from_slice(&chunk[..n]);
                                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        let head = String::from_utf8_lossy(&buf);
                        let mut lines = head.lines();
                        let request_line = lines.next().unwrap_or_default();
                        let mut parts = request_line.split_whitespace();
                        let method = parts.next().unwrap_or_default().to_owned();
                        let full_path = parts.next().unwrap_or_default().to_owned();
                        let path = full_path.split('?').next().unwrap_or_default().to_owned();
                        served
                            .lock()
                            .expect("request log")
                            .push(format!("{method} {path} {full_path}"));
                        let (mut status, mut body) = route(&method, &full_path);
                        if status == u16::MAX {
                            let (s2, b2) = route(&method, &path);
                            status = s2;
                            body = b2;
                        }
                        let reason = match status {
                            200 => "OK",
                            500 => "Internal Server Error",
                            _ => "Status",
                        };
                        let response = format!(
                            "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    });
                }
            });
            let auth = GithubTokenAuth::loopback_fixture(addr).expect("fixture auth");
            Ok(Fixture {
                addr,
                requests,
                auth,
            })
        })
    }

    async fn serve(
        routes: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> Fixture {
        Self::start(Arc::new(routes))
            .await
            .expect("server task")
            .expect("listener")
    }

    fn access(&self) -> WriteAccess<'_> {
        self.auth.write_access()
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("request log").clone()
    }

    fn method_counts(&self, method: &str, path: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| {
                let mut parts = r.split_whitespace();
                parts.next() == Some(method)
                    && parts
                        .next()
                        .is_some_and(|p| p.split('?').next() == Some(path))
            })
            .count()
    }
}

fn pr_body(state: &str, sha: &str) -> String {
    json!({"state": state, "head": {"sha": sha}}).to_string()
}

#[tokio::test]
async fn pull_head_returns_the_head_commit_of_an_open_pull_request() {
    let fixture = Fixture::serve(|_, path| {
        assert!(path == "/repos/o/r/pulls/7", "unexpected path {path}");
        (200, pr_body("open", "a".repeat(40).as_str()))
    })
    .await;
    let access = fixture.access();
    let head = access.pull_head("o/r", 7).await;
    assert_eq!(head, Ok(Some("a".repeat(40))));
    assert_eq!(fixture.method_counts("GET", "/user"), 0);
}

#[tokio::test]
async fn pull_head_is_none_for_a_closed_pull_request() {
    let fixture = Fixture::serve(|_, _| (200, pr_body("closed", "b".repeat(40).as_str()))).await;
    assert_eq!(
        fixture
            .access()
            .pull_head("o/r", 7)
            .await
            .expect("closed lookup"),
        None
    );
}

#[tokio::test]
async fn pull_head_is_an_error_for_an_unknown_state() {
    let fixture = Fixture::serve(|_, _| (200, pr_body("merged", "c"))).await;
    assert!(fixture.access().pull_head("o/r", 7).await.is_err());
}

#[tokio::test]
async fn upsert_comment_creates_when_no_marker_comment_exists() {
    let fixture = Fixture::serve(|method, path| match (method, path) {
        ("POST", "/repos/o/r/issues/7/comments") => (200, json!({"id": 9}).to_string()),
        ("GET", "/user") => (200, json!({"login": "scarlett-bot", "id": 5}).to_string()),
        _ if path.starts_with("/repos/o/r/issues/7/comments") => (200, "[]".to_owned()),
        _ => (500, "unexpected request".to_owned()),
    })
    .await;
    fixture
        .access()
        .upsert_comment("o/r", 7, "scarlett-review", "verdict: approve")
        .await
        .unwrap_or_else(|e| panic!("create: {e}; requests {:?}", fixture.requests()));
    let posts = fixture.method_counts("POST", "/repos/o/r/issues/7/comments");
    assert_eq!(posts, 1, "one POST expected, got {posts}");
    assert_eq!(
        fixture.method_counts("GET", "/repos/o/r/issues/comments/"),
        0
    );
}

#[tokio::test]
async fn upsert_comment_updates_only_our_matching_comment() {
    let existing = json!({
        "id": 42,
        "body": "scarlett-review\nold verdict",
        "performed_via_github_app": false,
        "user": {"login": "scarlett-bot", "type": "User"},
    });
    let stranger = json!({
        "id": 43,
        "body": "scarlett-review\nnot ours",
        "performed_via_github_app": false,
        "user": {"login": "someone-else", "type": "User"},
    });
    let fixture = Fixture::serve(move |method, full_path| match (method, full_path) {
        ("PATCH", "/repos/o/r/issues/comments/42") => (200, json!({"id": 42}).to_string()),
        ("POST", "/repos/o/r/issues/7/comments") => (500, "must not happen".to_owned()),
        _ if full_path.starts_with("/repos/o/r/issues/7/comments") => {
            (200, json!([existing.clone(), stranger.clone()]).to_string())
        }
        ("GET", "/user") => (200, json!({"login": "scarlett-bot", "id": 5}).to_string()),
        _ => (500, "unexpected request".to_owned()),
    })
    .await;
    fixture
        .access()
        .upsert_comment("o/r", 7, "scarlett-review", "verdict: approve")
        .await
        .unwrap_or_else(|e| panic!("update: {e}; requests {:?}", fixture.requests()));
    assert_eq!(
        fixture.method_counts("PATCH", "/repos/o/r/issues/comments/42"),
        1
    );
    assert_eq!(
        fixture.method_counts("PATCH", "/repos/o/r/issues/comments/43"),
        0
    );
    assert_eq!(
        fixture.method_counts("POST", "/repos/o/r/issues/7/comments"),
        0
    );
}

#[tokio::test]
async fn upsert_comment_writes_nothing_when_the_body_already_matches() {
    let existing = json!({
        "id": 42,
        "body": "scarlett-review\nverdict: approve",
        "performed_via_github_app": false,
        "user": {"login": "scarlett-bot", "type": "User"},
    });
    let fixture = Fixture::serve(move |method, path| match (method, path) {
        ("GET", "/user") => (200, json!({"login": "scarlett-bot", "id": 5}).to_string()),
        ("GET", path) if path.starts_with("/repos/o/r/issues/7/comments") => {
            (200, json!([existing.clone()]).to_string())
        }
        _ => (500, "unexpected request".to_owned()),
    })
    .await;
    fixture
        .access()
        .upsert_comment(
            "o/r",
            7,
            "scarlett-review",
            "scarlett-review\nverdict: approve",
        )
        .await
        .unwrap_or_else(|e| panic!("no-op: {e}; requests {:?}", fixture.requests()));
}

#[tokio::test]
async fn upsert_comment_only_updates_the_configured_app_bot() {
    let existing = json!({
        "id": 42,
        "body": "scarlett-review\nverdict: approve",
        "user": {"login": "scarlett-app[bot]", "type": "Bot"},
    });
    let fixture = Fixture::serve(move |method, full_path| match (method, full_path) {
        ("PATCH", "/repos/o/r/issues/comments/42") => (200, json!({"id": 42}).to_string()),
        ("POST", _) => (500, "no write expected".to_owned()),
        ("GET", "/user") => (
            403,
            json!({"message": "Resource not accessible"}).to_string(),
        ),
        _ if full_path.starts_with("/repos/o/r/issues/7/comments") => {
            (200, json!([{"id":41,"body":"scarlett-review","user":{"login":"other[bot]","type":"Bot"}},existing.clone()]).to_string())
        }
        _ => (500, "unexpected request".to_owned()),
    })
    .await;
    let mut access = fixture.access();
    access.app_login = Some("scarlett-app[bot]".to_owned());
    access.upsert_comment("o/r", 7, "scarlett-review", "verdict: approve")
        .await
        .unwrap_or_else(|e| {
            panic!(
                "bot comment recognised: {e}; requests {:?}",
                fixture.requests()
            )
        });
    assert_eq!(
        fixture.method_counts("PATCH", "/repos/o/r/issues/comments/42"),
        1
    );
}

#[tokio::test]
async fn upsert_comment_finds_ours_on_the_second_page() {
    let ours = json!({
        "id": 77,
        "body": "scarlett-review\nold",
        "performed_via_github_app": false,
        "user": {"login": "scarlett-bot", "type": "User"},
    });
    let full_page: Vec<_> = (0..100)
        .map(|i| {
            json!({
                "id": i,
                "body": format!("unrelated {i}"),
                "performed_via_github_app": false,
                "user": {"login": "someone-else", "type": "User"},
            })
        })
        .collect();
    let fixture = Fixture::serve(move |method, full_path| match (method, full_path) {
        ("PATCH", "/repos/o/r/issues/comments/77") => (200, json!({"id": 77}).to_string()),
        ("POST", _) => (500, "must not happen".to_owned()),
        ("GET", "/user") => (200, json!({"login": "scarlett-bot", "id": 5}).to_string()),
        _ if full_path.ends_with("page=1") => (200, serde_json::to_string(&full_page).unwrap()),
        _ if full_path.ends_with("page=2") => (200, json!([ours.clone()]).to_string()),
        _ => (500, "unexpected request".to_owned()),
    })
    .await;
    fixture
        .access()
        .upsert_comment("o/r", 7, "scarlett-review", "verdict: approve")
        .await
        .unwrap_or_else(|e| panic!("found on page 2: {e}; requests {:?}", fixture.requests()));
    assert_eq!(
        fixture.method_counts("PATCH", "/repos/o/r/issues/comments/77"),
        1
    );
}

#[tokio::test]
async fn a_failing_listing_posts_nothing() {
    let fixture = Fixture::serve(|method, path| match (method, path) {
        ("POST", _) => (500, "must not happen".to_owned()),
        ("GET", "/user") => (200, json!({"login": "scarlett-bot", "id": 5}).to_string()),
        _ if path.starts_with("/repos/o/r/issues/7/comments") => (500, "boom".to_owned()),
        _ => (500, "unexpected request".to_owned()),
    })
    .await;
    let result = fixture
        .access()
        .upsert_comment("o/r", 7, "scarlett-review", "verdict")
        .await;
    assert!(result.is_err(), "listing failure must surface");
    assert_eq!(
        fixture.method_counts("POST", "/repos/o/r/issues/7/comments"),
        0
    );
}
