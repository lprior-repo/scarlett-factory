use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use super::{API_BASE, has_next_page, read_json, reqwest, send_read};

#[path = "github-comments.rs"]
mod comments;

pub(in crate::units) struct WriteAccess<'a> {
    token: Cow<'a, str>,
    client: reqwest::Client,
    api: Cow<'a, str>,
    git: Cow<'a, str>,
}

#[derive(Debug)]
pub(in crate::units) struct PullRequest {
    pub(in crate::units) url: String,
    pub(in crate::units) number: u64,
    pub(in crate::units) repository_id: Option<u64>,
}

impl super::GithubTokenAuth {
    pub(in crate::units) fn write_access(&self) -> WriteAccess<'_> {
        #[cfg(any(test, feature = "e2e-lab"))]
        let (api, git) = if self.api_base == API_BASE {
            (API_BASE, "https://github.com")
        } else {
            (self.api_base.as_str(), self.api_base.as_str())
        };
        #[cfg(not(any(test, feature = "e2e-lab")))]
        let (api, git) = (API_BASE, "https://github.com");
        WriteAccess {
            token: Cow::Borrowed(&self.token),
            client: self.client.clone(),
            api: Cow::Borrowed(api),
            git: Cow::Borrowed(git),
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
            let access = auth.write_access();
            let (client, api, git) = (access.client, access.api.into_owned(), access.git.into_owned());
            return Ok(Some(WriteAccess {
                token: Cow::Owned(auth.token),
                client,
                api: Cow::Owned(api),
                git: Cow::Owned(git),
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
            api: Cow::Borrowed(API_BASE),
            git: Cow::Borrowed("https://github.com"),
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
        let mut request = self.client.request(method, format!("{}{path}", self.api))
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
            self.client, self.api.as_ref(), self.token.into_owned(),
        )
    }
    pub(in crate::units) fn push(&self, dir: &Path, oid: &str, slug: &str, branch: &str) -> bool {
        if !valid_slug(slug) || self.token.is_empty() {
            return false;
        }
        let remote = format!("{}/{slug}.git", self.git);
        let encoded = STANDARD.encode(format!("x-access-token:{}", self.token));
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
                if self.git.starts_with("https:") {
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
                &remote,
                &format!("{oid}:refs/heads/{branch}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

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
        let mut url = reqwest::Url::parse(&format!("{}/repos/{slug}/pulls", self.api)).ok()?;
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
                let url = format!("https://github.com/{slug}/pull/{number}");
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
                .patch(format!("{}/repos/{slug}/pulls/{old}", self.api)),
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
            .post(format!("{}/repos/{slug}/pulls", self.api))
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
        let body: Value = response.json().await.ok()?;
        let number = body["number"].as_u64().filter(|n| *n > 0)?;
        let url = body["html_url"].as_str()?;
        (body["head"]["sha"] == oid && url == format!("https://github.com/{slug}/pull/{number}"))
            .then(|| PullRequest {
                url: url.to_owned(),
                number,
                repository_id: body["base"]["repo"]["id"].as_u64(),
            })
    }
}
