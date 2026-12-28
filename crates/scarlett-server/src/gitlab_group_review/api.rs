//! GitLab.com API client for the group review lane.
//!
//! A Rust port of `scripts/gitlab-group-review.py` and
//! `scripts/gitlab-review-coverage.py`, replacing `glab` subprocesses with
//! direct `reqwest` calls. Requests are shaped by typed `gitlab` SDK endpoints
//! (`gitlab::api::Endpoint`), while the transport stays local: only
//! `gitlab.com` is ever contacted, redirects are disabled, every request is
//! timed out and every response is size-capped. The access token is read from
//! the service environment (`GITLAB_ACCESS_TOKEN`) and never appears in error
//! messages.

use std::borrow::Cow;
use std::error::Error as StdError;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, anyhow, bail, ensure};
use gitlab::api::common::NameOrId;
use gitlab::api::projects::merge_requests::MergeRequest;
use gitlab::api::projects::merge_requests::notes::{
    CreateMergeRequestNote, EditMergeRequestNote, MergeRequestNotes,
};
use gitlab::api::users::CurrentUser;
use gitlab::api::{Endpoint, QueryParams};
use rig_reqwest::reqwest::{
    Method,
    header::{ACCEPT, CONTENT_TYPE, HeaderValue, RETRY_AFTER},
};
use serde_json::Value;
use url::Url;

/// One request, like the 120s `glab` timeout in the Python scripts.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// JSON responses (MR objects, paged lists, note bodies) are small.
const JSON_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// `MAX_DIFF` from `scripts/gitlab-local-review.py`.
const RAW_DIFF_BYTES: usize = 12 * 1024 * 1024;
/// Rows per page; 100 pages bounds a scan at 10,000 rows.
const PER_PAGE: usize = 100;
const MAX_PAGES: usize = 100;
const BASE: &str = "https://gitlab.com/api/v4/";

/// Returned for an HTTP 429 or while the local per-host cooldown is active.
#[derive(Debug)]
pub(super) struct Throttled;

impl fmt::Display for Throttled {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("GitLab rate limit exceeded")
    }
}

impl StdError for Throttled {}

pub(super) struct Client {
    http: rig_reqwest::reqwest::Client,
    token: HeaderValue,
    base: Url,
}

impl Client {
    pub(super) fn new() -> anyhow::Result<Self> {
        let token = crate::launch_environment::var("SCARLETT_GITLAB_GROUP_REVIEW_TOKEN")
            .or_else(|| crate::launch_environment::var("GITLAB_ACCESS_TOKEN"))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .context("GITLAB_ACCESS_TOKEN is not set")?;
        Self::from_base(Url::parse(BASE).context("invalid GitLab API base")?, &token)
    }

    fn from_base(base: Url, token: &str) -> anyhow::Result<Self> {
        ensure!(
            !token.is_empty() && token.bytes().all(|byte| (b' '..=b'~').contains(&byte)),
            "GITLAB_ACCESS_TOKEN must be nonempty printable ASCII"
        );
        let mut header = HeaderValue::from_str(token)
            .context("GITLAB_ACCESS_TOKEN is not a valid header value")?;
        header.set_sensitive(true);
        let http = rig_reqwest::reqwest::Client::builder()
            .no_hickory_dns()
            .no_proxy()
            .redirect(rig_reqwest::reqwest::redirect::Policy::none())
            .retry(rig_reqwest::reqwest::retry::never())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .context("could not build the GitLab HTTP client")?;
        Ok(Self {
            http,
            token: header,
            base,
        })
    }

    /// `authenticate` in `gitlab-group-review.py`: the token must belong to
    /// the configured author.
    pub(super) async fn authenticate(&self, author: u64) -> anyhow::Result<()> {
        let endpoint = CurrentUser::builder()
            .build()
            .map_err(|error| anyhow!("invalid current-user endpoint: {error}"))?;
        let value = self.json(&endpoint, JSON_RESPONSE_BYTES).await?;
        let id = positive_id(value.get("id"), "user id")?;
        ensure!(
            id == author,
            "GitLab user id does not match the configured author"
        );
        Ok(())
    }

    pub(super) async fn inventory(&self, group: &str) -> anyhow::Result<Vec<(u64, u64, String)>> {
        ensure!(
            !group.is_empty() && !group.starts_with('/') && !group.ends_with('/'),
            "invalid group"
        );
        let rows = self
            .paginated(&GroupMergeRequests { group }, JSON_RESPONSE_BYTES)
            .await?;
        let mut result = Vec::with_capacity(rows.len());
        for mr in rows {
            let project = positive_id(mr.get("project_id"), "project id")?;
            let iid = positive_id(mr.get("iid"), "merge request iid")?;
            ensure!(
                mr.get("state").and_then(Value::as_str) == Some("opened"),
                "inconsistent open MR list"
            );
            let head = mr
                .get("sha")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("missing merge request head sha"))?;
            ensure!(is_sha(head), "invalid merge request head sha");
            result.push((project, iid, head.to_owned()));
        }
        Ok(result)
    }

    pub(super) async fn revision(
        &self,
        group: &str,
        project: u64,
        iid: u64,
        head: &str,
    ) -> anyhow::Result<(String, usize)> {
        ensure!(is_sha(head), "invalid head SHA");
        let endpoint = MergeRequest::builder()
            .project(project)
            .merge_request(iid)
            .build()
            .map_err(|error| anyhow!("invalid merge request endpoint: {error}"))?;
        let mr = self.json(&endpoint, JSON_RESPONSE_BYTES).await?;
        ensure!(
            positive_id(mr.get("project_id"), "project id")? == project,
            "inconsistent project id"
        );
        ensure!(
            positive_id(mr.get("iid"), "merge request iid")? == iid,
            "inconsistent merge request iid"
        );
        ensure!(
            mr.get("state").and_then(Value::as_str) == Some("opened"),
            "merge request is not open"
        );
        let url = mr
            .get("web_url")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing merge request URL"))?;
        ensure!(
            url.starts_with(&format!("https://gitlab.com/{group}/"))
                && url.ends_with(&format!("/-/merge_requests/{iid}")),
            "merge request is outside target namespace"
        );
        let refs = mr
            .get("diff_refs")
            .ok_or_else(|| anyhow!("missing diff refs"))?;
        let sha = mr
            .get("sha")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing head SHA"))?;
        let ref_head = refs
            .get("head_sha")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing diff head SHA"))?;
        let base = refs
            .get("base_sha")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing base SHA"))?;
        ensure!(
            sha == head && ref_head == head && is_sha(base),
            "merge request revision changed"
        );
        let changes = mr
            .get("changes_count")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing changes count"))?;
        ensure!(
            !changes.is_empty()
                && changes.bytes().all(|b| b.is_ascii_digit())
                && !changes.starts_with('0'),
            "invalid changes count"
        );
        Ok((
            base.to_owned(),
            changes.parse().context("invalid changes count")?,
        ))
    }

    pub(super) async fn raw(&self, project: u64, iid: u64) -> anyhow::Result<String> {
        let bytes = self
            .send(&RawDiffs { project, iid }, RAW_DIFF_BYTES)
            .await?;
        String::from_utf8(bytes).context("raw diff is not UTF-8")
    }

    pub(super) async fn notes(&self, project: u64, iid: u64) -> anyhow::Result<Vec<Value>> {
        let endpoint = MergeRequestNotes::builder()
            .project(project)
            .merge_request(iid)
            .build()
            .map_err(|error| anyhow!("invalid merge request notes endpoint: {error}"))?;
        let rows = self.paginated(&endpoint, JSON_RESPONSE_BYTES).await?;
        for note in &rows {
            ensure!(note.is_object(), "invalid note response");
        }
        Ok(rows)
    }

    pub(super) async fn write(
        &self,
        project: u64,
        iid: u64,
        existing: Option<u64>,
        body: &str,
    ) -> anyhow::Result<u64> {
        ensure!(
            !body.is_empty() && body.len() <= 15_000,
            "invalid note body"
        );
        let value = match existing {
            Some(note) => {
                let endpoint = EditMergeRequestNote::builder()
                    .project(project)
                    .merge_request(iid)
                    .note(note)
                    .body(body)
                    .build()
                    .map_err(|error| anyhow!("invalid note edit endpoint: {error}"))?;
                self.json(&endpoint, JSON_RESPONSE_BYTES).await?
            }
            None => {
                let endpoint = CreateMergeRequestNote::builder()
                    .project(project)
                    .merge_request(iid)
                    .body(body)
                    .build()
                    .map_err(|error| anyhow!("invalid note create endpoint: {error}"))?;
                self.json(&endpoint, JSON_RESPONSE_BYTES).await?
            }
        };
        let id = positive_id(value.get("id"), "note id")?;
        ensure!(
            existing.is_none_or(|old| old == id),
            "GitLab returned a different note id"
        );
        Ok(id)
    }

    /// Resolve a typed endpoint into an absolute URL on the pinned base.
    fn endpoint_url(&self, endpoint: &impl Endpoint) -> anyhow::Result<Url> {
        let path = endpoint.endpoint();
        ensure!(
            !path.is_empty() && !path.starts_with('/'),
            "invalid GitLab endpoint path"
        );
        let mut url = self
            .base
            .join(path.as_ref())
            .context("invalid GitLab endpoint")?;
        endpoint.parameters().add_to_url(&mut url);
        Ok(url)
    }

    async fn json(&self, endpoint: &impl Endpoint, limit: usize) -> anyhow::Result<Value> {
        let bytes = self.send(endpoint, limit).await?;
        serde_json::from_slice(&bytes).context("invalid GitLab JSON response")
    }

    async fn paginated(
        &self,
        endpoint: &impl Endpoint,
        limit: usize,
    ) -> anyhow::Result<Vec<Value>> {
        ensure!(
            endpoint.method() == Method::GET,
            "paged endpoint is not a GET"
        );
        let base = self.endpoint_url(endpoint)?;
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut url = base.clone();
            url.query_pairs_mut()
                .append_pair("page", &page.to_string())
                .append_pair("per_page", &PER_PAGE.to_string());
            let bytes = self.send_url(Method::GET, url, None, limit).await?;
            let value: Value =
                serde_json::from_slice(&bytes).context("invalid GitLab JSON response")?;
            let rows = value
                .as_array()
                .ok_or_else(|| anyhow!("GitLab list response is not an array"))?;
            let count = rows.len();
            all.extend(rows.iter().cloned());
            if count < PER_PAGE {
                return Ok(all);
            }
        }
        bail!("GitLab pagination exceeded the page limit")
    }

    async fn send(&self, endpoint: &impl Endpoint, limit: usize) -> anyhow::Result<Vec<u8>> {
        let url = self.endpoint_url(endpoint)?;
        let body = endpoint
            .body()
            .map_err(|error| anyhow!("invalid GitLab request body: {error}"))?;
        self.send_url(endpoint.method(), url, body, limit).await
    }

    async fn send_url(
        &self,
        method: Method,
        url: Url,
        body: Option<(&'static str, Vec<u8>)>,
        limit: usize,
    ) -> anyhow::Result<Vec<u8>> {
        ensure!(
            url.scheme() == "https" && url.host_str() == Some("gitlab.com"),
            "GitLab endpoint is not gitlab.com HTTPS"
        );
        let mut permit = crate::gitlab_pacing::acquire("gitlab.com")
            .await
            .map_err(|_| anyhow::Error::new(Throttled))?;
        let mut request = self
            .http
            .request(method, url)
            .header(ACCEPT, "application/json")
            .header("private-token", self.token.clone());
        if let Some((mime, data)) = body {
            request = request.header(CONTENT_TYPE, mime).body(data);
        }
        let mut response = request.send().await.context("GitLab request failed")?;
        let status = response.status();
        permit.observe(
            status.as_u16(),
            response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
        );
        if status == 429 {
            return Err(anyhow::Error::new(Throttled));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("GitLab response interrupted")?
        {
            ensure!(
                chunk.len() <= limit.saturating_sub(bytes.len()),
                "GitLab response exceeded size limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        ensure!(status.is_success(), "GitLab request returned HTTP {status}");
        Ok(bytes)
    }
}

/// `GET /groups/:id/merge_requests`, which the typed SDK does not model.
struct GroupMergeRequests<'a> {
    group: &'a str,
}

impl Endpoint for GroupMergeRequests<'_> {
    fn method(&self) -> Method {
        Method::GET
    }

    fn endpoint(&self) -> Cow<'static, str> {
        format!(
            "groups/{}/merge_requests",
            NameOrId::Name(self.group.into())
        )
        .into()
    }

    fn parameters(&self) -> QueryParams<'_> {
        let mut params = QueryParams::default();
        params
            .push("scope", "all")
            .push("state", "opened")
            .push("order_by", "created_at")
            .push("sort", "asc")
            .push("per_page", PER_PAGE as u64);
        params
    }
}

/// `GET /projects/:id/merge_requests/:iid/raw_diffs`, which the typed SDK does
/// not model (its `diffs` endpoint returns a JSON array instead of a unified
/// diff).
struct RawDiffs {
    project: u64,
    iid: u64,
}

impl Endpoint for RawDiffs {
    fn method(&self) -> Method {
        Method::GET
    }

    fn endpoint(&self) -> Cow<'static, str> {
        format!(
            "projects/{}/merge_requests/{}/raw_diffs",
            self.project, self.iid
        )
        .into()
    }
}

fn positive_id(value: Option<&Value>, name: &str) -> anyhow::Result<u64> {
    let id = value
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("missing or invalid {name}"))?;
    ensure!(id > 0, "missing or invalid {name}");
    Ok(id)
}
fn is_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use gitlab::api::Endpoint as _;
    use rig_reqwest::reqwest::Method;

    use super::{BASE, GroupMergeRequests, RawDiffs, Throttled, is_sha};
    use gitlab::api::projects::merge_requests::notes::EditMergeRequestNote;
    use url::Url;

    #[test]
    fn sha_requires_exact_hex() {
        assert!(is_sha(&"a".repeat(40)));
        assert!(!is_sha(&"a".repeat(39)));
    }

    #[test]
    fn inventory_endpoint_is_group_scoped_and_bounded() {
        let endpoint = GroupMergeRequests { group: "org/sub" };
        assert_eq!(endpoint.method(), Method::GET);
        assert_eq!(endpoint.endpoint(), "groups/org%2Fsub/merge_requests");
        let mut url = Url::parse(BASE).expect("base URL");
        endpoint.parameters().add_to_url(&mut url);
        let query = url.query().unwrap_or_default();
        assert!(query.contains("scope=all"), "{query}");
        assert!(query.contains("state=opened"), "{query}");
        assert!(query.contains("per_page=100"), "{query}");
    }

    #[test]
    fn throttled_is_typed_rather_than_textual() {
        assert!(anyhow::Error::new(Throttled).is::<Throttled>());
        let unrelated = anyhow::anyhow!("GitLab request returned HTTP 429");
        assert!(!unrelated.is::<Throttled>());
    }

    #[test]
    fn raw_diff_endpoint_targets_the_merge_request() {
        let endpoint = RawDiffs { project: 7, iid: 2 };
        assert_eq!(endpoint.method(), Method::GET);
        assert_eq!(endpoint.endpoint(), "projects/7/merge_requests/2/raw_diffs");
    }

    #[test]
    fn note_edit_endpoint_identifies_the_note() {
        let endpoint = EditMergeRequestNote::builder()
            .project(7u64)
            .merge_request(2u64)
            .note(9u64)
            .body("body")
            .build()
            .expect("note edit endpoint");
        assert_eq!(endpoint.method(), Method::PUT);
        assert_eq!(endpoint.endpoint(), "projects/7/merge_requests/2/notes/9");
    }
}
