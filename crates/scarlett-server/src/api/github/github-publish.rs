use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use super::{API_BASE, reqwest};

#[path = "github-comments.rs"]
mod comments;

pub(in crate::units) struct WriteAccess<'a> {
    token: Cow<'a, str>,
    client: &'a reqwest::Client,
    api: &'a str,
    git: &'a str,
}

#[derive(Debug)]
pub(in crate::units) struct PullRequest {
    pub(in crate::units) url: String,
    pub(in crate::units) number: u64,
    pub(in crate::units) repository_id: Option<u64>,
}

impl super::GithubTokenAuth {
    pub(in crate::units) fn write_access(&self) -> WriteAccess<'_> {
        #[cfg(test)]
        let (api, git) = if self.api_base.starts_with("http://127.0.0.1:") {
            (self.api_base.as_str(), self.api_base.as_str())
        } else {
            (API_BASE, "https://github.com")
        };
        #[cfg(not(test))]
        let (api, git) = (API_BASE, "https://github.com");
        WriteAccess {
            token: Cow::Borrowed(&self.token),
            client: &self.client,
            api,
            git,
        }
    }
}

impl crate::units::ProjectReads {
    pub(in crate::units) async fn github_write_access(
        &self,
        installation: Option<u64>,
    ) -> Option<WriteAccess<'_>> {
        if let Some(auth) = &self.github_token {
            return Some(auth.write_access());
        }
        let app = self.github_app.as_ref()?;
        let token = app.installation_access_token(installation? as f64).await?;
        Some(WriteAccess {
            token: Cow::Owned(token),
            client: &app.client,
            api: API_BASE,
            git: "https://github.com",
        })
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
    pub(in crate::units) fn run_client(self) -> scarlett_runtime::run_api::github::ReqwestGithubClient {
        scarlett_runtime::run_api::github::ReqwestGithubClient::with_client(
            self.client.clone(), self.api, self.token.into_owned(),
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
        ]);
        let rows: Vec<Value> = self
            .client
            .get(url)
            .bearer_auth(&*self.token)
            .header(reqwest::header::USER_AGENT, "scarlett-factory")
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        let mut matching = rows.into_iter().filter_map(|pr| {
            let number = pr["number"].as_u64().filter(|n| *n > 0)?;
            let url = format!("https://github.com/{slug}/pull/{number}");
            (pr["html_url"] == url
                && pr["head"]["ref"] == branch
                && pr["base"]["ref"] == base
                && pr["head"]["sha"] == oid
                && pr["head"]["repo"]["full_name"] == slug)
                .then(|| PullRequest {
                    url,
                    number,
                    repository_id: pr["base"]["repo"]["id"].as_u64(),
                })
        });
        let result = matching.next()?;
        matching.next().is_none().then_some(result)
    }

    pub(in crate::units) async fn close_pull(&self, slug: &str, old: i64, new: u64) -> bool {
        if !valid_slug(slug) {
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
        closed
            && sent(
                self.client
                    .post(format!("{}/repos/{slug}/issues/{old}/comments", self.api)),
                serde_json::json!({"body":format!("Replaced by #{new}, which addresses the review.")}),
            )
            .await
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
