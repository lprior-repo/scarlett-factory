//! Native GitHub REST adapter for the four reads the shipped integration performs
//! (`fetchIssueState`, `listOpenIssueStates`, `listPullRequests`, `getPullRequest`).
//!
//! Requests and error translation follow `@octokit/request`'s `fetch-wrapper`. The HTTP
//! port is [`GithubTransport`]; nothing here touches the network.

mod error;
mod ops;
mod value;

use std::collections::BTreeMap;

pub use error::{Body, GithubError, GithubResponse, TransportError, decode_body, error_message};
pub use ops::{Auth, Connection, GithubRest};

/// Base URL Octokit sends every request to.
pub const API_BASE: &str = "https://api.github.com";
/// `accept` header Octokit sends on every request.
pub const ACCEPT: &str = "application/vnd.github.v3+json";
/// `user-agent` header the shipped integration's Octokit instance sends.
pub const USER_AGENT: &str = "octokit-rest.js/22.0.1 octokit-core.js/7.0.8 Node.js/26";

/// A GET the adapter issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRequest {
    pub url: String,
    pub headers: BTreeMap<&'static str, String>,
}

/// Sends one GET and returns the raw response. Production code supplies the host HTTP
/// client; tests supply a replay queue.
pub trait GithubTransport {
    /// Sends one GET. The future must be `Send`: the production transport runs on Tokio.
    fn get(
        &mut self,
        request: &GithubRequest,
    ) -> impl Future<Output = Result<GithubResponse, TransportError>> + Send;
}

/// Issues one authenticated GET and applies `fetch-wrapper`'s rules: a transport failure
/// becomes a status-500 `HttpError` with a cause; a status of 400 or above becomes an
/// `HttpError` whose message is [`error_message`] of the decoded body.
pub(crate) async fn get_body(
    transport: &mut impl GithubTransport,
    token: &str,
    url: String,
) -> Result<Body, GithubError> {
    let headers = BTreeMap::from([
        ("accept", ACCEPT.to_owned()),
        ("authorization", format!("token {token}")),
        ("user-agent", USER_AGENT.to_owned()),
    ]);
    let request = GithubRequest { url, headers };
    let response = transport
        .get(&request)
        .await
        .map_err(|failure| GithubError::http(500, failure.message, true))?;
    let status = response.status;
    let body = decode_body(response);
    if status >= 400 {
        return Err(GithubError::http(status, error_message(&body), false));
    }
    Ok(body)
}
