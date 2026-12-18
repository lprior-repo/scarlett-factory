use std::borrow::Cow;
use std::path::Path;
use std::process::{Command, Stdio};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

use super::{API_BASE, reqwest};

pub(in crate::units) struct WriteAccess<'a> {
    token: Cow<'a, str>,
    client: &'a reqwest::Client,
    api: &'a str,
    git: &'a str,
}

impl crate::units::ProjectReads {
    pub(in crate::units) async fn github_write_access(
        &self,
        installation: Option<u64>,
    ) -> Option<WriteAccess<'_>> {
        if let Some(auth) = &self.github_token {
            #[cfg(test)]
            let (api, git) = if auth.api_base.starts_with("http://127.0.0.1:") {
                (auth.api_base.as_str(), auth.api_base.as_str())
            } else {
                (API_BASE, "https://github.com")
            };
            #[cfg(not(test))]
            let (api, git) = (API_BASE, "https://github.com");
            return Some(WriteAccess {
                token: Cow::Borrowed(&auth.token),
                client: &auth.client,
                api,
                git,
            });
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
    pub(in crate::units) fn push(&self, dir: &Path, oid: &str, slug: &str, branch: &str) -> bool {
        if !valid_slug(slug) || self.token.is_empty() {
            return false;
        }
        let remote = format!("{}/{slug}.git", self.git);
        let encoded = STANDARD.encode(format!("x-access-token:{}", self.token));
        Command::new("/usr/bin/timeout")
            .current_dir(dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/nonexistent")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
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
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", format!("http.{remote}.extraHeader"))
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Basic {encoded}"),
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

    pub(in crate::units) async fn create_pull(
        &self,
        slug: &str,
        payload: &Value,
    ) -> Option<(String, u64)> {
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
        (url == format!("https://github.com/{slug}/pull/{number}"))
            .then(|| (url.to_owned(), number))
    }
}
