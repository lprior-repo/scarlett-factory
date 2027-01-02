use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use super::{GithubEndpoint, has_next_page, read_json, reqwest, send_read};

#[path = "github-comments.rs"]
mod comments;

pub(in crate::units) struct WriteAccess<'a> {
    token: Cow<'a, str>,
    client: reqwest::Client,
    endpoint: GithubEndpoint,
    app_login: Option<String>,
}

#[derive(Debug)]
pub(in crate::units) struct PullRequest {
    pub(in crate::units) url: String,
    pub(in crate::units) number: u64,
    pub(in crate::units) repository_id: Option<u64>,
}

impl super::GithubTokenAuth {
    pub(in crate::units) fn write_access(&self) -> WriteAccess<'_> {
        WriteAccess {
            token: Cow::Borrowed(&self.token),
            client: self.client.clone(),
            endpoint: self.endpoint.clone(),
            app_login: None,
        }
    }
}

impl crate::units::ProjectReads {
    pub(in crate::units) async fn github_write_access(
        &self,
        org: &str,
        installation: Option<u64>,
        reviewer: bool,
    ) -> Result<Option<WriteAccess<'_>>, &'static str> {
        if let Some(auth) = self.stored_github_auth(org, reviewer).await? {
            return Ok(Some(WriteAccess {
                token: Cow::Owned(auth.token),
                client: auth.client,
                endpoint: auth.endpoint,
                app_login: None,
            }));
        }
        if let Some(auth) = &self.github_token {
            return Ok(Some(auth.write_access()));
        }
        let (Some(app), Some(installation)) = (&self.github_app, installation) else {
            return Ok(None);
        };
        Ok(app.installation_access_token(installation as f64).await.map(|token| WriteAccess {
            token: Cow::Owned(token),
            client: app.client.clone(),
            endpoint: app.endpoint.clone(),
            app_login: Some(format!("{}[bot]", app.slug)),
        }))
    }
}

fn valid_slug(slug: &str) -> bool {
    let valid = |segment: &str| {
        !matches!(segment, "" | "." | "..")
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    slug.split_once('/')
        .is_some_and(|(owner, repo)| valid(owner) && valid(repo))
}

impl WriteAccess<'_> {
    pub(in crate::units) async fn board_request(
        &self, method: reqwest::Method, path: &str, body: Option<Value>, key: Option<uuid::Uuid>,
    ) -> Result<Value, reqwest::StatusCode> {
        let read = method == reqwest::Method::GET;
        let mut request = self.client.request(method, format!("{}{path}", self.endpoint.api()))
            .bearer_auth(&*self.token)
            .header(reqwest::header::USER_AGENT, "scarlett-factory")
            .header(reqwest::header::ACCEPT, "application/vnd.github+json");
        if let Some(body) = body { request = request.json(&body); }
        if let Some(key) = key { request = request.header("idempotency-key", key.to_string()); }
        let response = if read { super::send_read(request).await } else { request.send().await }
            .map_err(|_| reqwest::StatusCode::BAD_GATEWAY)?;
        if !response.status().is_success() { return Err(response.status()); }
        super::read_json(response).await.ok_or(reqwest::StatusCode::BAD_GATEWAY)
    }

    pub(in crate::units) fn run_client(self) -> scarlett_runtime::run_api::github::ReqwestGithubClient {
        scarlett_runtime::run_api::github::ReqwestGithubClient::with_client(
            self.client, self.endpoint.api(), self.token.into_owned(),
        )
    }
    pub(in crate::units) fn push(&self, dir: &Path, oid: &str, slug: &str, branch: &str) -> bool {
        if !valid_slug(slug) || self.token.is_empty() {
            return false;
        }
        let remote = format!("{}/{slug}.git", self.endpoint.git());
        let encoded = STANDARD.encode(format!("x-access-token:{}", self.token));
        push_exact(dir, oid, &remote, &encoded, branch)
    }
}

pub(in crate::units) fn push_exact(dir: &Path, oid: &str, remote: &str, encoded: &str, branch: &str) -> bool {
        let mut git_config = match tempfile::Builder::new()
            .prefix("scarlett-git-")
            .tempfile_in(dir)
        {
            Ok(file) => file,
            Err(_) => return false,
        };
        let config =
            format!("[http \"{remote}\"]\n\textraHeader = Authorization: Basic {encoded}\n");
        if git_config.write_all(config.as_bytes()).is_err() || git_config.flush().is_err() {
            return false;
        }
        let config_path = git_config.path().to_owned();
        Command::new("/usr/bin/timeout")
            .current_dir(dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/nonexistent")
            .env("GIT_CONFIG_GLOBAL", &config_path)
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env(
                "GIT_ALLOW_PROTOCOL",
                if remote.starts_with("https:") {
                    "https"
                } else {
                    "http"
                },
            )
            .args([
                "--kill-after=2s",
                "60s",
                "/usr/bin/git",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "credential.helper=",
                "-c",
                "http.followRedirects=false",
                "push",
                "--no-verify",
                "--no-recurse-submodules",
                "--",
                remote,
                &format!("{oid}:refs/heads/{branch}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

impl WriteAccess<'_> {
    pub(in crate::units) async fn existing_pull(
        &self,
        slug: &str,
        branch: &str,
        base: &str,
        oid: &str,
    ) -> Option<PullRequest> {
        if !valid_slug(slug) {
            return None;
        }
        let (owner, _) = slug.split_once('/')?;
        let head = format!("{owner}:{branch}");
        let mut url = reqwest::Url::parse(&format!("{}/repos/{slug}/pulls", self.endpoint.api())).ok()?;
        url.query_pairs_mut().extend_pairs([
            ("head", head.as_str()),
            ("base", base),
            ("state", "open"),
            ("per_page", "100"),
        ]);
        let mut matched = None;
        for page in 1..=10 {
            let mut page_url = url.clone();
            page_url.query_pairs_mut().append_pair("page", &page.to_string());
            let request = self.client.get(page_url).bearer_auth(&*self.token)
                .header(reqwest::header::USER_AGENT, "scarlett-factory")
                .header(reqwest::header::ACCEPT, "application/vnd.github+json");
            let response = send_read(request).await.ok()?.error_for_status().ok()?;
            let next = has_next_page(&response);
            let rows: Vec<Value> = read_json(response).await?;
            if rows.len() > 100 { return None; }
            for pull in rows {
                if pull["head"]["ref"] != branch || pull["base"]["ref"] != base
                    || pull["head"]["sha"] != oid || pull["head"]["repo"]["full_name"] != slug {
                    continue;
                }
                let number = pull["number"].as_u64().filter(|n| *n != 0)?;
                let url = self.endpoint.pull_url(slug, number);
                if pull["html_url"] != url || matched.is_some() { return None; }
                matched = Some(PullRequest { url, number, repository_id: pull["base"]["repo"]["id"].as_u64() });
            }
            if !next { return matched; }
        }
        None
    }

    pub(in crate::units) async fn close_pull(&self, slug: &str, old: i64, new: u64) -> bool {
        let Ok(old) = u64::try_from(old) else { return false; };
        if !valid_slug(slug) || old == 0 || new == 0 {
            return false;
        }
        let sent = |request: reqwest::RequestBuilder, body: Value| async move {
            request
                .bearer_auth(&*self.token)
                .header(reqwest::header::USER_AGENT, "scarlett-factory")
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .json(&body)
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
        };
        let closed = sent(
            self.client
                .patch(format!("{}/repos/{slug}/pulls/{old}", self.endpoint.api())),
            serde_json::json!({"state":"closed"}),
        )
        .await;
        if !closed { return false; }
        let marker = format!("<!-- scarlett-replacement:{new} -->");
        let comment = format!("{marker}\nReplaced by #{new}, which addresses the review.");
        self.upsert_comment(slug, old, &marker, &comment).await.is_ok()
    }

    pub(in crate::units) async fn create_pull(
        &self,
        slug: &str,
        payload: &Value,
        oid: &str,
    ) -> Option<PullRequest> {
        if !valid_slug(slug) {
            return None;
        }
        let response = self
            .client
            .post(format!("{}/repos/{slug}/pulls", self.endpoint.api()))
            .bearer_auth(&*self.token)
            .header(reqwest::header::USER_AGENT, "scarlett-factory")
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .json(payload)
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body: Value = read_json(response).await?;
        let number = body["number"].as_u64().filter(|n| *n > 0)?;
        let url = body["html_url"].as_str()?;
        (body["head"]["sha"] == oid && url == self.endpoint.pull_url(slug, number))
            .then(|| PullRequest {
                url: url.to_owned(),
                number,
                repository_id: body["base"]["repo"]["id"].as_u64(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::{get, post}};
    use scarlett_runtime::run_api::github::{GithubClient, GithubError};
    use serde_json::json;

    #[tokio::test]
    async fn run_github_client_refuses_redirects() -> anyhow::Result<()> {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let calls = Arc::new(AtomicUsize::new(0));
        let redirected = calls.clone();
        let app = Router::new()
            .route("/repos/octo/repo", get(|| async { (axum::http::StatusCode::FOUND, [(axum::http::header::LOCATION, "/redirect-target")]) }))
            .route("/redirect-target", get(move || {
                let redirected = redirected.clone();
                async move {
                    redirected.fetch_add(1, Ordering::Relaxed);
                    axum::http::StatusCode::NO_CONTENT
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let auth = super::super::GithubTokenAuth::loopback_fixture(listener.local_addr()?)?;
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let result = auth.write_access().run_client().repository("octo", "repo").await;
        task.abort();
        assert!(matches!(result, Err(GithubError::Http(message)) if message.contains("302")));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[tokio::test]
    async fn create_pull_refuses_oversized_otherwise_valid_response() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let auth = super::super::GithubTokenAuth::loopback_fixture(address)?;
        let url = format!("http://{address}/octo/repo/pull/42");
        let app = Router::new().route("/repos/octo/repo/pulls", post(move |axum::Json(payload): axum::Json<Value>| {
            let url = url.clone();
            async move {
                let mut reply = json!({"number": 42, "html_url": url, "head": {"sha": "fixture-oid"}, "base": {"repo": {"id": 7}}});
                if payload["large"] == true {
                    reply["padding"] = Value::String("x".repeat(super::super::MAX_JSON_BODY_BYTES));
                }
                (axum::http::StatusCode::CREATED, axum::Json(reply))
            }
        }));
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let access = auth.write_access();
        let accepted = access.create_pull("octo/repo", &json!({"large": false}), "fixture-oid").await;
        let refused = access.create_pull("octo/repo", &json!({"large": true}), "fixture-oid").await;
        task.abort();
        assert_eq!(anyhow::Context::context(accepted, "small valid pull was refused")?.repository_id, Some(7));
        assert!(refused.is_none());
        Ok(())
    }
}
