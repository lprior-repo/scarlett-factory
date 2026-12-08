//! GitHub App collaborator lookup for author-gated webhooks: App JWT, installation token,
//! and `GET /repos/{repo}/collaborators/{login}/permission`. Any failure resolves to `None`,
//! which the sender gate treats as unauthorized, as the original's octokit path does.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use factory_github::github_rest::{
    GithubRequest, GithubResponse, GithubRest, GithubTransport, TransportError,
};
use factory_github::js::js_number_string;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use indexmap::IndexMap;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

const API_BASE: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const JWT_CLOCK_SKEW_SECS: u64 = 60;
const JWT_LIFETIME_SECS: u64 = 600;

/// The original's collaborator cache lifetime and size bound.
const COLLABORATOR_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const COLLABORATOR_CACHE_MAX_ENTRIES: usize = 1000;
/// Octokit's installation-token cache lifetime: one minute inside GitHub's one-hour token.
const INSTALLATION_TOKEN_CACHE_TTL: Duration = Duration::from_secs(59 * 60);
/// The original's installation-token cache bound (`integration.js`), evicted least-recently-used.
const INSTALLATION_TOKEN_CACHE_MAX_ENTRIES: usize = 1000;

/// The GitHub App credentials the collaborator lookup signs with. Clones share one lookup cache.
#[derive(Clone)]
pub(crate) struct GithubAppAuth {
    app_id: String,
    private_key: String,
    pub(crate) slug: String,
    client: reqwest::Client,
    /// `API_BASE` in production; loopback servers in tests.
    api_base: String,
    lookups: Arc<CollaboratorLookups>,
}

/// Successful collaborator answers and the lookups still running, keyed by
/// `installation:repository:login-lowercase`.
#[derive(Default)]
struct CollaboratorLookups {
    cache: Mutex<IndexMap<String, CachedPermission>>,
    in_flight: Mutex<HashMap<String, Shared<BoxFuture<'static, Option<String>>>>>,
    tokens: Mutex<TokenCache>,
}

/// Installation tokens by installation id: at most `INSTALLATION_TOKEN_CACHE_MAX_ENTRIES`,
/// least-recently-used evicted first. Expired entries are dropped when a lookup finds them.
#[derive(Default)]
struct TokenCache {
    entries: IndexMap<String, CachedToken>,
}

impl TokenCache {
    /// The token for `key` if still fresh at `now`; a hit becomes the most recently used.
    fn get(&mut self, key: &str, now: Instant) -> Option<String> {
        let entry = self.entries.shift_remove(key)?;
        if entry.expires_at <= now {
            return None;
        }
        let token = entry.token.clone();
        self.entries.insert(key.to_owned(), entry);
        Some(token)
    }

    /// Stores `key` as the most recently used entry, evicting the least recently used beyond the bound.
    fn insert(&mut self, key: String, token: CachedToken) {
        self.entries.shift_remove(&key);
        self.entries.insert(key, token);
        while self.entries.len() > INSTALLATION_TOKEN_CACHE_MAX_ENTRIES {
            self.entries.shift_remove_index(0);
        }
    }

    fn remove(&mut self, key: &str) {
        self.entries.shift_remove(key);
    }
}

struct CachedPermission {
    permission: String,
    expires_at: Instant,
}

struct CachedToken {
    token: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
struct InstallationToken {
    token: String,
    expires_at: String,
}

#[derive(Deserialize)]
struct CollaboratorPermission {
    permission: String,
}

impl GithubAppAuth {
    pub(crate) fn new(
        app_id: String,
        private_key: String,
        slug: String,
        extra_root: Option<reqwest::Certificate>,
    ) -> Result<Self, reqwest::Error> {
        let mut builder = reqwest::Client::builder().timeout(REQUEST_TIMEOUT);
        if let Some(root) = extra_root {
            builder = builder.add_root_certificate(root);
        }
        let client = builder.build()?;
        Ok(Self {
            app_id,
            private_key,
            slug,
            client,
            api_base: API_BASE.to_owned(),
            lookups: Arc::default(),
        })
    }

    /// A GitHub REST client that shares this App's HTTP client and API base.
    pub(crate) fn rest(&self) -> GithubRest<ReqwestGithubTransport> {
        GithubRest::with_api_base(
            ReqwestGithubTransport {
                client: self.client.clone(),
            },
            self.api_base.clone(),
        )
    }

    #[cfg(test)]
    fn with_api_base(mut self, api_base: String) -> Self {
        self.api_base = api_base;
        self
    }

    /// The collaborator's permission level on `repository` (`owner/name`), or `None`. A
    /// successful answer is cached for 30 minutes. Concurrent lookups for one key share a
    /// single request, which runs to completion even if this caller stops waiting.
    pub(crate) async fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &str,
    ) -> Option<String> {
        let key = format!(
            "{}:{repository}:{}",
            js_number_string(installation_id),
            login.to_lowercase()
        );
        let pending = {
            let mut cache = locked(&self.lookups.cache);
            let fresh = cache
                .get(&key)
                .filter(|entry| entry.expires_at > Instant::now());
            if let Some(entry) = fresh {
                return Some(entry.permission.clone());
            }
            cache.shift_remove(&key);
            let mut in_flight = locked(&self.lookups.in_flight);
            match in_flight.get(&key) {
                Some(shared) => shared.clone(),
                None => {
                    let shared = self.spawn_lookup(&key, installation_id, repository, login);
                    in_flight.insert(key, shared.clone());
                    shared
                }
            }
        };
        pending.await
    }

    /// Runs the lookup on its own task, so the cache is filled even when every waiter gives up.
    fn spawn_lookup(
        &self,
        key: &str,
        installation_id: f64,
        repository: &str,
        login: &str,
    ) -> Shared<BoxFuture<'static, Option<String>>> {
        let auth = self.clone();
        let key = key.to_owned();
        let repository = repository.to_owned();
        let login = login.to_owned();
        let task = tokio::spawn(async move {
            let permission = auth
                .fetch_permission(installation_id, &repository, &login)
                .await;
            if let Some(answer) = &permission {
                let mut cache = locked(&auth.lookups.cache);
                cache.insert(
                    key.clone(),
                    CachedPermission {
                        permission: answer.clone(),
                        expires_at: Instant::now() + COLLABORATOR_CACHE_TTL,
                    },
                );
                if cache.len() > COLLABORATOR_CACHE_MAX_ENTRIES {
                    cache.shift_remove_index(0);
                }
            }
            locked(&auth.lookups.in_flight).remove(&key);
            permission
        });
        async move { task.await.ok().flatten() }.boxed().shared()
    }

    /// One uncached lookup: the installation's token (shared by every login on it), then the
    /// collaborator's permission. A 401 drops the cached token so the next lookup mints one.
    async fn fetch_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &str,
    ) -> Option<String> {
        let token = self.installation_token(installation_id).await?;
        let parts = factory_github::rest::split_repo_full_name(repository)?;
        let path = factory_github::rest::collaborator_permission_path(&parts, login);
        let response = self
            .client
            .get(format!("{}{path}", self.api_base))
            .bearer_auth(&token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header(reqwest::header::USER_AGENT, "scarlett-factory")
            .send()
            .await
            .ok()?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            locked(&self.lookups.tokens).remove(&js_number_string(installation_id));
            return None;
        }
        let body = response.error_for_status().ok()?.bytes().await.ok()?;
        let permission: CollaboratorPermission = serde_json::from_slice(&body).ok()?;
        Some(permission.permission)
    }

    /// The installation's access token. Octokit's auth-app reuses a minted token until its
    /// 59-minute cache TTL lapses (`cache.js`), and this also stops at GitHub's `expires_at`.
    pub(crate) async fn installation_token(&self, installation_id: f64) -> Option<String> {
        let key = js_number_string(installation_id);
        if let Some(token) = locked(&self.lookups.tokens).get(&key, Instant::now()) {
            return Some(token);
        }
        let jwt = self.app_jwt()?;
        let issued: InstallationToken = send_json(
            self.client
                .post(format!(
                    "{}/app/installations/{key}/access_tokens",
                    self.api_base
                ))
                .bearer_auth(jwt)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .header(reqwest::header::USER_AGENT, "scarlett-factory"),
        )
        .await?;
        let ttl_end = Instant::now() + INSTALLATION_TOKEN_CACHE_TTL;
        let expires_at = DateTime::parse_from_rfc3339(&issued.expires_at)
            .ok()
            .map_or(ttl_end, |github| {
                let remaining = (github.with_timezone(&Utc) - Utc::now())
                    .to_std()
                    .unwrap_or_default();
                (Instant::now() + remaining).min(ttl_end)
            });
        locked(&self.lookups.tokens).insert(
            key,
            CachedToken {
                token: issued.token.clone(),
                expires_at,
            },
        );
        Some(issued.token)
    }

    /// An RS256 App JWT: `iss` is the App ID, valid from a minute ago for ten minutes.
    fn app_jwt(&self) -> Option<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = URL_SAFE_NO_PAD.encode(
            json!({
                "iat": now - JWT_CLOCK_SKEW_SECS,
                "exp": now + JWT_LIFETIME_SECS,
                "iss": self.app_id,
            })
            .to_string(),
        );
        let signing_input = format!("{header}.{claims}");
        let der = pem_der(&self.private_key)?;
        let key = RsaKeyPair::from_der(&der)
            .or_else(|_| RsaKeyPair::from_pkcs8(&der))
            .ok()?;
        let mut signature = vec![0_u8; key.public().modulus_len()];
        key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        )
        .ok()?;
        Some(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature)
        ))
    }
}

/// The App's HTTP client as the GitHub REST transport. A send or body failure becomes
/// `fetch failed`, the message Node's `fetch` gives Octokit.
pub(crate) struct ReqwestGithubTransport {
    client: reqwest::Client,
}

impl GithubTransport for ReqwestGithubTransport {
    fn get(
        &mut self,
        request: &GithubRequest,
    ) -> impl Future<Output = Result<GithubResponse, TransportError>> + Send {
        let client = self.client.clone();
        let url = request.url.clone();
        let headers = request.headers.clone();
        async move {
            let mut builder = client.get(url);
            for (name, value) in headers {
                builder = builder.header(name, value);
            }
            let failed = || TransportError {
                message: "fetch failed".to_owned(),
            };
            let response = builder.send().await.map_err(|_| failed())?;
            let status = response.status().as_u16();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let body = response.text().await.map_err(|_| failed())?;
            Ok(GithubResponse {
                status,
                content_type,
                body,
            })
        }
    }
}

/// Locks `mutex`, recovering from poisoning: the cache only ever holds completed answers.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends `request` and parses a successful JSON body; any transport, status, or parse
/// failure resolves to `None`.
async fn send_json<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> Option<T> {
    let body = request
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .bytes()
        .await
        .ok()?;
    serde_json::from_slice(&body).ok()
}

/// The DER body of a PEM private key. Keys stored in env files often keep literal `\n`
/// escapes, which are restored to line breaks first.
fn pem_der(pem: &str) -> Option<Vec<u8>> {
    let normalized = pem.replace("\\n", "\n");
    let body: String = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    STANDARD.decode(body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(expires_at: Instant) -> CachedToken {
        CachedToken {
            token: "t".to_owned(),
            expires_at,
        }
    }

    #[test]
    fn token_cache_evicts_least_recently_used_beyond_the_bound() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        let mut cache = TokenCache::default();
        for id in 0..INSTALLATION_TOKEN_CACHE_MAX_ENTRIES {
            cache.insert(id.to_string(), token(later));
        }
        assert_eq!(cache.get("0", now).as_deref(), Some("t"));
        cache.insert("new".to_owned(), token(later));
        assert_eq!(cache.entries.len(), INSTALLATION_TOKEN_CACHE_MAX_ENTRIES);
        assert!(
            cache.get("1", now).is_none(),
            "least recently used is evicted"
        );
        assert!(
            cache.get("0", now).is_some(),
            "a recent hit survives eviction"
        );
        assert!(cache.get("new", now).is_some());
    }

    #[test]
    fn token_cache_drops_an_expired_entry_when_found() {
        let now = Instant::now();
        let mut cache = TokenCache::default();
        cache.insert("expired".to_owned(), token(now - Duration::from_secs(1)));
        cache.insert("fresh".to_owned(), token(now + Duration::from_secs(60)));
        assert!(cache.get("expired", now).is_none());
        assert_eq!(
            cache.entries.len(),
            1,
            "the expired entry is removed, not just skipped"
        );
        assert!(cache.get("fresh", now).is_some());
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use factory_github::github_rest::{Auth, Connection};
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const CAPTURE: &str =
        include_str!("../factory-github/tests/fixtures/github_rest_capture.jsonl");

    fn row(name: &str) -> Value {
        CAPTURE
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("capture row is JSON"))
            .find(|row| row["name"] == name)
            .expect("capture row exists")
    }

    /// A loopback server that answers each connection with the next canned response (`None`
    /// closes the socket unanswered) and returns the request heads it read, in order.
    async fn serve(
        responses: Vec<Option<(u16, Option<String>, String)>>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback bind");
        let base = format!("http://{}", listener.local_addr().expect("local address"));
        let handle = tokio::spawn(async move {
            let mut heads = Vec::new();
            for response in responses {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut head = Vec::new();
                let mut chunk = [0_u8; 1024];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = socket.read(&mut chunk).await.expect("read request");
                    if read == 0 {
                        break;
                    }
                    head.extend_from_slice(&chunk[..read]);
                }
                heads.push(String::from_utf8(head).expect("request head is UTF-8"));
                if let Some((status, content_type, body)) = response {
                    let content_type = content_type
                        .map(|value| format!("content-type: {value}\r\n"))
                        .unwrap_or_default();
                    let reply = format!(
                        "HTTP/1.1 {status} Test\r\n{content_type}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket
                        .write_all(reply.as_bytes())
                        .await
                        .expect("write response");
                }
            }
            heads
        });
        (base, handle)
    }

    fn header_value(head: &str, name: &str) -> Option<String> {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    /// The request line and every captured header must match what the transport sent, with
    /// the capture's `<token>` placeholder standing for `token`.
    fn assert_matches_capture(head: &str, case: &Value, token: &str) {
        let request = &case["requests"][0];
        let url = request["url"].as_str().expect("capture url");
        let path = url
            .strip_prefix("https://api.github.com")
            .expect("capture url is on api.github.com");
        assert!(
            head.starts_with(&format!("GET {path} HTTP/1.1\r\n")),
            "request line: {head}"
        );
        for (name, value) in request["headers"].as_object().expect("capture headers") {
            let expected = if name == "authorization" {
                format!("token {token}")
            } else {
                value.as_str().expect("header value").to_owned()
            };
            assert_eq!(
                header_value(head, name).as_deref(),
                Some(expected.as_str()),
                "header {name}"
            );
        }
    }

    fn canned(row: &Value) -> Option<(u16, Option<String>, String)> {
        let response = &row["responses"][0];
        Some((
            u16::try_from(response["status"].as_u64().expect("status")).expect("u16 status"),
            response["contentType"].as_str().map(str::to_owned),
            response["body"].as_str().unwrap_or_default().to_owned(),
        ))
    }

    fn rest_at(base: String) -> GithubRest<ReqwestGithubTransport> {
        GithubAppAuth::new("1".to_owned(), String::new(), "slug".to_owned(), None)
            .expect("client builds")
            .with_api_base(base)
            .rest()
    }

    #[tokio::test]
    async fn issue_state_sends_the_captured_request_and_returns_the_captured_result() {
        let case = row("fetchIssueState open mixed labels");
        let (base, server) = serve(vec![canned(&case)]).await;
        let mut rest = rest_at(base);
        let issue = rest
            .fetch_issue_state(
                Auth {
                    installation_id: 1,
                    token: "tok",
                },
                "o/r",
                7,
            )
            .await;
        let heads = server.await.expect("server task");
        assert_matches_capture(&heads[0], &case, "tok");
        assert_eq!(issue, Some(case["result"].clone()));
    }

    #[tokio::test]
    async fn unauthorized_pull_request_list_surfaces_the_status_and_message() {
        let case = row("listPullRequests 401");
        let (base, server) = serve(vec![canned(&case)]).await;
        let mut rest = rest_at(base);
        let error = rest
            .list_pull_requests(
                Connection::AppInstallation(Auth {
                    installation_id: 1,
                    token: "tok",
                }),
                "o/r",
                None,
                None,
                None,
            )
            .await
            .expect_err("a 401 is an error");
        let heads = server.await.expect("server task");
        assert_matches_capture(&heads[0], &case, "tok");
        assert_eq!(error.status, Some(401));
        assert_eq!(error.message, "Bad credentials - https://docs/rest");
    }

    #[tokio::test]
    async fn unanswered_connection_is_a_500_fetch_failure() {
        let (base, server) = serve(vec![None]).await;
        let mut rest = rest_at(base);
        let error = rest
            .list_pull_requests(
                Connection::AppInstallation(Auth {
                    installation_id: 1,
                    token: "tok",
                }),
                "o/r",
                None,
                None,
                None,
            )
            .await
            .expect_err("a dropped connection is an error");
        server.await.expect("server task");
        assert_eq!(error.status, Some(500));
        assert_eq!(error.message, "fetch failed");
    }
}
