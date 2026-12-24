use rig_reqwest::reqwest;
use serde_json::{Value, json};

use super::super::GithubTokenAuth;
use super::WriteAccess;

/// GitHub caps issue comments at 100 per page; ten pages is a generous bound.
const COMMENT_PAGE_SIZE: u64 = 100;
const MAX_COMMENT_PAGES: u64 = 10;

impl WriteAccess<'_> {
    fn api_request(&self, method: reqwest::Method, url: String) -> reqwest::RequestBuilder {
        self.client
            .request(method, url)
            .bearer_auth(&*self.token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header(reqwest::header::USER_AGENT, "scarlett-factory")
    }

    /// The head commit of an open pull request; `None` when it is no longer open.
    pub(in crate::units) async fn pull_head(
        &self,
        slug: &str,
        number: u64,
    ) -> Result<Option<String>, String> {
        if !super::super::super::github_collaborator::publish::valid_slug(slug) {
            return Err(format!("invalid repository slug {slug:?}"));
        }
        let response = self
            .api_request(
                reqwest::Method::GET,
                format!("{}/repos/{slug}/pulls/{number}", self.api),
            )
            .send()
            .await
            .map_err(|_| "pull request lookup failed".to_owned())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("pull request lookup returned HTTP {status}"));
        }
        let pull: Value = response
            .json()
            .await
            .map_err(|_| "pull request lookup returned invalid JSON".to_owned())?;
        match pull["state"].as_str() {
            Some("open") => {
                let sha = pull["head"]["sha"]
                    .as_str()
                    .filter(|sha| !sha.is_empty())
                    .ok_or("open pull request is missing its head commit")?;
                Ok(Some(sha.to_owned()))
            }
            Some("closed") => Ok(None),
            _ => Err("pull request lookup returned an unknown state".to_owned()),
        }
    }

    /// Keeps exactly one comment containing `marker`: updates ours or creates it.
    pub(in crate::units) async fn upsert_comment(
        &self,
        slug: &str,
        number: u64,
        marker: &str,
        body: &str,
    ) -> Result<(), String> {
        if !super::super::super::github_collaborator::publish::valid_slug(slug) {
            return Err(format!("invalid repository slug {slug:?}"));
        }
        if self.token.is_empty() {
            return Err("missing GitHub token".to_owned());
        }
        // Ownership: a personal token can identify its viewer through /user, but
        // an installation token cannot (GitHub answers 403 there), so fall back
        // to bot-authored comments. Anything else failing is an outage, not an
        // unknown viewer: we would mistake our own comment for a stranger's and
        // post a duplicate.
        let viewer = self.viewer_login().await?;
        let found = self
            .find_own_comment(slug, number, marker, viewer.as_deref())
            .await?;
        match found {
            Some((id, Some(existing))) if existing == body => Ok(()),
            Some((id, _)) => {
                // 404 means our comment was deleted mid-flight: recreate. A
                // refusal (403) must not fan out into duplicate comments.
                let response = self
                    .api_request(
                        reqwest::Method::PATCH,
                        format!("{}/repos/{slug}/issues/comments/{id}", self.api),
                    )
                    .json(&json!({ "body": body }))
                    .send()
                    .await
                    .map_err(|_| "updating the review comment failed".to_owned())?;
                let status = response.status();
                if status.is_success() {
                    Ok(())
                } else if status == reqwest::StatusCode::NOT_FOUND {
                    self.create_comment(slug, number, body).await
                } else {
                    Err(format!(
                        "updating the review comment returned HTTP {status}"
                    ))
                }
            }
            None => self.create_comment(slug, number, body).await,
        }
    }

    /// The viewer's login; `Ok(None)` only when GitHub answers 403, which is
    /// how an installation token is refused on `/user` and means the viewer is
    /// genuinely unknown.
    async fn viewer_login(&self) -> Result<Option<String>, String> {
        let response = self
            .api_request(reqwest::Method::GET, format!("{}/user", self.api))
            .send()
            .await
            .map_err(|_| "identifying the GitHub viewer failed".to_owned())?;
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(format!(
                "identifying the GitHub viewer returned HTTP {}",
                response.status()
            ));
        }
        let user: Value = response
            .json()
            .await
            .map_err(|_| "identifying the GitHub viewer returned invalid JSON".to_owned())?;
        let login = user["login"]
            .as_str()
            .map(str::trim)
            .filter(|login| !login.is_empty())
            .ok_or("identifying the GitHub viewer returned no login")?;
        Ok(Some(login.to_owned()))
    }

    /// Returns `(comment id, current body)` of the first comment of ours that
    /// contains `marker`. A failed listing is an error, never a reason to post.
    async fn find_own_comment(
        &self,
        slug: &str,
        number: u64,
        marker: &str,
        viewer: Option<&str>,
    ) -> Result<Option<(u64, Option<String>)>, String> {
        for page in 1..=MAX_COMMENT_PAGES {
            let response = self
                .api_request(
                    reqwest::Method::GET,
                    format!(
                        "{}/repos/{slug}/issues/{number}/comments?per_page={COMMENT_PAGE_SIZE}&page={page}",
                        self.api
                    ),
                )
                .send()
                .await
                .map_err(|_| "listing the pull request comments failed".to_owned())?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!(
                    "listing the pull request comments returned HTTP {status}"
                ));
            }
            let comments: Vec<Value> = response.json().await.map_err(|_| {
                "listing the pull request comments returned invalid JSON".to_owned()
            })?;
            let complete = comments.len() < COMMENT_PAGE_SIZE as usize;
            for comment in &comments {
                let body = comment["body"].as_str().unwrap_or_default();
                if !body.contains(marker) || !is_ours(comment, viewer) {
                    continue;
                }
                let Some(id) = comment["id"].as_u64() else {
                    continue;
                };
                return Ok(Some((id, comment["body"].as_str().map(ToOwned::to_owned))));
            }
            if complete {
                return Ok(None);
            }
        }
        Err(format!(
            "the pull request has more than {} comments; refusing to guess",
            MAX_COMMENT_PAGES * COMMENT_PAGE_SIZE
        ))
    }

    async fn create_comment(&self, slug: &str, number: u64, body: &str) -> Result<(), String> {
        let response = self
            .api_request(
                reqwest::Method::POST,
                format!("{}/repos/{slug}/issues/{number}/comments", self.api),
            )
            .json(&json!({ "body": body }))
            .send()
            .await
            .map_err(|_| "creating the review comment failed".to_owned())?;
        let status = response.status();
        status
            .is_success()
            .then_some(())
            .ok_or_else(|| format!("creating the review comment returned HTTP {status}"))
    }
}

fn is_ours(comment: &Value, viewer: Option<&str>) -> bool {
    let author = comment["user"]["login"].as_str().unwrap_or_default();
    match viewer {
        Some(login) => login.eq_ignore_ascii_case(author),
        None => comment["user"]["type"].as_str() == Some("Bot"),
    }
}

#[cfg(test)]
#[path = "github-comments-tests.rs"]
mod tests;
