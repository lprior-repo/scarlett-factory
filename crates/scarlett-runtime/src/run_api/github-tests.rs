use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::{GithubClient, GithubError, ReqwestGithubClient};

#[derive(Clone, Default)]
struct CapturedRequest {
    method: String,
    path: String,
    body: String,
    authorization: Option<String>,
}

async fn serve_once(
    status: u16,
    body: &'static str,
) -> (String, tokio::task::JoinHandle<CapturedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let address = format!("http://{}", listener.local_addr().expect("local addr"));
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept one connection");
        let mut buffer = vec![0_u8; 16 * 1024];
        let mut read = 0;
        loop {
            let received = socket
                .read(&mut buffer[read..])
                .await
                .expect("read request");
            read += received;
            let text = String::from_utf8_lossy(&buffer[..read]);
            if text.contains("\r\n\r\n") {
                let headers_end = text.find("\r\n\r\n").expect("headers terminator");
                let head = &text[..headers_end];
                let declared = head
                    .split("\r\n")
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        (name.eq_ignore_ascii_case("content-length"))
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let body_len = text.len() - headers_end - 4;
                if body_len >= declared {
                    break;
                }
            }
            if received == 0 {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buffer[..read]).to_owned();
        let (head, body_bytes) = text.split_once("\r\n\r\n").expect("request head and body");
        let mut lines = head.split("\r\n");
        let request_line = lines.next().expect("request line").to_owned();
        let authorization = lines.find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("authorization")
                .then(|| value.trim().to_owned())
        });
        let mut head_and_body = request_line.split(' ');
        let method = head_and_body.next().expect("method").to_owned();
        let path = head_and_body.next().expect("path").to_owned();
        let reason = if status == 204 { "No Content" } else { "Mock" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
        socket.flush().await.expect("flush response");
        socket.shutdown().await.expect("shutdown socket");
        CapturedRequest {
            method,
            path,
            body: body_bytes.to_owned(),
            authorization,
        }
    });
    (address, handle)
}

fn client(address: &str) -> ReqwestGithubClient {
    ReqwestGithubClient::new(address, "test-token-123")
}

#[tokio::test]
async fn pull_request_sends_get_and_decodes_details() {
    let (address, handle) = serve_once(
        200,
        r#"{
            "title": "Fix flake",
            "state": "open",
            "draft": false,
            "merged": false,
            "additions": 12,
            "deletions": 3,
            "changed_files": 4,
            "user": {"login": "octo-author"},
            "head": {"ref": "run-branch"},
            "base": {"ref": "main"},
            "created_at": "2027-01-01T00:00:00Z",
            "updated_at": "2027-01-02T00:00:00Z",
            "body": "Details here",
            "merged_at": null,
            "mergeable": true
        }"#,
    )
    .await;
    let details = client(&address)
        .pull_request("octo", "repo", 42)
        .await
        .expect("pull request details");
    let request = handle.await.expect("server task");
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/repos/octo/repo/pulls/42");
    assert!(request.body.is_empty());
    assert_eq!(
        request.authorization.as_deref(),
        Some("Bearer test-token-123")
    );
    assert_eq!(details.title, "Fix flake");
    assert_eq!(details.state, "open");
    assert!(!details.draft);
    assert!(!details.merged);
    assert_eq!(details.additions, 12);
    assert_eq!(details.deletions, 3);
    assert_eq!(details.changed_files, 4);
    assert_eq!(details.author.login, "octo-author");
    assert_eq!(details.head_branch, "run-branch");
    assert_eq!(details.base_branch, "main");
    assert_eq!(details.timestamps.created_at, "2027-01-01T00:00:00Z");
    assert_eq!(details.timestamps.updated_at, "2027-01-02T00:00:00Z");
    assert_eq!(details.body.as_deref(), Some("Details here"));
    assert_eq!(details.merged_at, None);
    assert_eq!(details.mergeable, Some(true));
}

#[tokio::test]
async fn merge_sends_put_json_and_maps_404() {
    let (address, handle) = serve_once(404, r#"{"message":"Not Found"}"#).await;
    let error = client(&address)
        .merge_pull_request("octo", "repo", 7, "squash", Some("reviewed-head"))
        .await
        .expect_err("merge of missing pull request");
    let request = handle.await.expect("server task");
    assert_eq!(request.method, "PUT");
    assert_eq!(request.path, "/repos/octo/repo/pulls/7/merge");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&request.body).expect("merge body"),
        json!({"merge_method": "squash", "sha": "reviewed-head"})
    );
    assert_eq!(error, GithubError::NotFound);
}

#[tokio::test]
async fn close_sends_patch_state_closed() {
    let (address, handle) = serve_once(200, r#"{"state": "closed"}"#).await;
    client(&address)
        .close_pull_request("octo", "repo", 9)
        .await
        .expect("close success");
    let request = handle.await.expect("server task");
    assert_eq!(request.method, "PATCH");
    assert_eq!(request.path, "/repos/octo/repo/pulls/9");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&request.body).expect("close body"),
        json!({"state": "closed"})
    );
}

#[tokio::test]
async fn repository_sends_get_and_maps_404() {
    let (address, handle) = serve_once(404, r#"{"message":"Not Found"}"#).await;
    let error = client(&address)
        .repository("octo", "missing")
        .await
        .expect_err("missing repository");
    let request = handle.await.expect("server task");
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/repos/octo/missing");
    assert_eq!(error, GithubError::NotFound);
}

#[tokio::test]
async fn repository_decodes_details() {
    let (address, handle) = serve_once(
        200,
        r#"{"default_branch": "trunk", "private": true, "permissions": {"push": true}}"#,
    )
    .await;
    let repository = client(&address)
        .repository("octo", "repo")
        .await
        .expect("repository details");
    handle.await.expect("server task");
    assert_eq!(repository.default_branch, "trunk");
    assert!(repository.private);
    assert_eq!(repository.permissions, Some(json!({"push": true})));
}

#[tokio::test]
async fn unauthorized_and_forbidden_map_to_dedicated_errors() {
    let (address, handle) = serve_once(401, r#"{"message":"Bad credentials"}"#).await;
    let error = client(&address)
        .repository("octo", "repo")
        .await
        .expect_err("unauthorized repository");
    handle.await.expect("server task");
    assert_eq!(error, GithubError::Unauthorized);
    let (address, handle) = serve_once(403, r#"{"message":"Forbidden"}"#).await;
    let error = client(&address)
        .pull_request("octo", "repo", 1)
        .await
        .expect_err("forbidden pull request");
    handle.await.expect("server task");
    assert_eq!(error, GithubError::Forbidden);
}

#[tokio::test]
async fn server_errors_map_to_unavailable_and_bad_json_to_invalid_response() {
    let (address, handle) = serve_once(503, "").await;
    let error = client(&address)
        .repository("octo", "repo")
        .await
        .expect_err("unavailable repository");
    handle.await.expect("server task");
    assert!(matches!(error, GithubError::Unavailable(_)));
    let (address, handle) = serve_once(200, "not json").await;
    let error = client(&address)
        .repository("octo", "repo")
        .await
        .expect_err("invalid repository body");
    handle.await.expect("server task");
    assert!(matches!(error, GithubError::InvalidResponse(_)));
}

#[tokio::test]
async fn create_pull_request_posts_title_head_base_and_body() {
    let (address, handle) = serve_once(
        201,
        r#"{
            "number": 42,
            "html_url": "https://github.com/octo/repo/pull/42",
            "state": "open",
            "merged": false,
            "head": {"ref": "run-branch"}
        }"#,
    )
    .await;
    let created = client(&address)
        .create_pull_request(
            "octo",
            "repo",
            super::CreatePullRequest {
                title: "Fix flake",
                head: "run-branch",
                base: "main",
                body: "Body text",
            },
        )
        .await
        .expect("created pull request");
    let request = handle.await.expect("server task");
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/repos/octo/repo/pulls");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&request.body).expect("create body"),
        json!({
            "title": "Fix flake",
            "head": "run-branch",
            "base": "main",
            "body": "Body text"
        })
    );
    assert_eq!(created.number, 42);
    assert_eq!(created.html_url, "https://github.com/octo/repo/pull/42");
    assert_eq!(created.state, "open");
    assert!(!created.merged);
    assert_eq!(created.head_branch, "run-branch");
}

#[tokio::test]
async fn find_open_pull_request_returns_the_exact_head_branch_match() {
    let (address, handle) = serve_once(
        200,
        r#"[
            {
                "number": 1,
                "html_url": "https://github.com/octo/repo/pull/1",
                "state": "open",
                "head": {"ref": "other-branch"}
            },
            {
                "number": 2,
                "html_url": "https://github.com/octo/repo/pull/2",
                "state": "open",
                "head": {"ref": "run-branch"}
            }
        ]"#,
    )
    .await;
    let found = client(&address)
        .find_open_pull_request("octo", "repo", "run-branch")
        .await
        .expect("list open pull requests");
    let request = handle.await.expect("server task");
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.path,
        "/repos/octo/repo/pulls?state=open&head=octo%3Arun-branch&per_page=100&page=1"
    );
    let found = found.expect("matching pull request");
    assert_eq!(found.number, 2);
    assert_eq!(found.head_branch, "run-branch");
}

#[tokio::test]
async fn find_open_pull_request_returns_none_without_a_match() {
    let (address, handle) = serve_once(200, "[]").await;
    let found = client(&address)
        .find_open_pull_request("octo", "repo", "run-branch")
        .await
        .expect("list open pull requests");
    handle.await.expect("server task");
    assert_eq!(found, None);
}
