use rig_reqwest::reqwest;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use indexmap::IndexMap;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use scarlett_runtime::github::js::js_number_string;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

#[cfg(target_os = "linux")]
#[path = "github-publish.rs"]
mod publish;
pub(in crate::units) use publish::{PullRequest, WriteAccess};

const API_BASE: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const JWT_CLOCK_SKEW_SECS: u64 = 60;
const JWT_LIFETIME_SECS: u64 = 600;

const COLLABORATOR_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const COLLABORATOR_CACHE_MAX_ENTRIES: usize = 1000;
const INSTALLATION_TOKEN_CACHE_TTL: Duration = Duration::from_secs(59 * 60);
const INSTALLATION_TOKEN_CACHE_MAX_ENTRIES: usize = 1000;

fn github_get(client: &reqwest::Client, token: &str, path: &str) -> reqwest::RequestBuilder {
    github_get_at(client, token, API_BASE, path)
}

#[cfg(feature = "e2e-lab")]
pub(crate) fn github_lab_base() -> Result<String, String> {
    if !crate::launch_root::lab_mode() {
        return Err("GitHub fixture base requires SCARLETT_LAB_MODE=yes".to_owned());
    }
    let value = std::env::var("SCARLETT_E2E_GITHUB_BASE")
        .map_err(|_| "SCARLETT_E2E_GITHUB_BASE is required".to_owned())?;
    let parsed = url::Url::parse(&value).map_err(|error| error.to_string())?;
    if parsed.scheme() != "http"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.host().is_some_and(|host| match host {
            url::Host::Ipv4(address) => address.is_loopback(),
            url::Host::Ipv6(address) => address.is_loopback(),
            url::Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        })
    {
        return Err("SCARLETT_E2E_GITHUB_BASE must be a loopback http URL".to_owned());
    }
    let mut base = parsed.to_string();
    while base.ends_with('/') {
        base.pop();
    }
    Ok(base)
}

#[cfg(feature = "e2e-lab")]
pub(crate) fn github_lab_client(api_base: &str) -> Result<GithubTokenAuth, reqwest::Error> {
    Ok(GithubTokenAuth {
        token: "**redacted**".to_owned(),
        client: reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?,
        api_base: api_base.to_owned(),
    })
}

fn github_get_at(
    client: &reqwest::Client,
    token: &str,
    api_base: &str,
    path: &str,
) -> reqwest::RequestBuilder {
    client
        .get(format!("{api_base}{path}"))
        .bearer_auth(token)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header(reqwest::header::USER_AGENT, "scarlett-factory")
}

#[derive(Clone)]
pub(crate) struct GithubAppAuth {
    app_id: String,
    private_key: String,
    pub(crate) slug: String,
    client: reqwest::Client,
    lookups: Arc<CollaboratorLookups>,
}

pub(crate) struct GithubTokenAuth {
    token: String,
    client: reqwest::Client,
    #[cfg(any(test, feature = "e2e-lab"))]
    api_base: String,
}

impl super::ProjectReads {
    pub(super) async fn stored_github_auth(&self, org: &str, reviewer: bool) -> Result<Option<GithubTokenAuth>, &'static str> {
        let Some(token) = super::github_pat::stored_token(self, org, reviewer).await? else {
            return Ok(None);
        };
        if let Some(auth) = &self.github_token {
            return Ok(Some(GithubTokenAuth {
                token,
                client: auth.client.clone(),
                #[cfg(any(test, feature = "e2e-lab"))]
                api_base: auth.api_base.clone(),
            }));
        }
        GithubTokenAuth::new(token, None).map(Some).map_err(|_| "Could not initialize GitHub client")
    }

    pub(super) async fn github_get(
        &self,
        org: &str,
        installation_id: f64,
        path: &str,
    ) -> Option<reqwest::Response> {
        let stored = self.stored_github_auth(org, false).await.ok()?;
        if let Some(token) = stored.as_ref().or(self.github_token.as_deref()) {
            return send_read(token.get(path)).await.ok();
        }
        self.github_app
            .as_ref()?
            .installation_response(installation_id, path)
            .await
    }
}

impl GithubTokenAuth {
    pub(crate) fn new(
        token: String,
        extra_root: Option<reqwest::Certificate>,
    ) -> Result<Self, reqwest::Error> {
        let mut builder = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(root) = extra_root {
            builder = builder.add_root_certificate(root);
        }
        Ok(Self {
            token,
            client: builder.build()?,
            #[cfg(any(test, feature = "e2e-lab"))]
            api_base: API_BASE.to_owned(),
        })
    }

    pub(super) fn get(&self, path: &str) -> reqwest::RequestBuilder {
        #[cfg(not(any(test, feature = "e2e-lab")))]
        let api_base = API_BASE;
        #[cfg(any(test, feature = "e2e-lab"))]
        let api_base = self.api_base.as_str();
        github_get_at(&self.client, &self.token, api_base, path)
    }

    #[cfg(test)]
    pub(super) fn loopback_fixture(address: std::net::SocketAddr) -> Result<Self, reqwest::Error> {
        Ok(Self {
            token: "fixture-token".to_owned(),
            client: reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()?,
            api_base: format!("http://{address}"),
        })
    }

    pub(super) async fn owner(&self) -> Option<(String, String)> {
        let user: serde_json::Value = send_json(self.get("/user")).await?;
        let id = user["id"].as_u64()?;
        let login = user["login"].as_str()?.trim();
        (!login.is_empty()).then(|| (id.to_string(), login.to_owned()))
    }
}

#[derive(Default)]
struct CollaboratorLookups {
    cache: Mutex<IndexMap<String, CachedPermission>>,
    in_flight: Mutex<HashMap<String, Shared<BoxFuture<'static, Option<String>>>>>,
    tokens: Mutex<TokenCache>,
}

#[derive(Default)]
struct TokenCache {
    entries: IndexMap<String, CachedToken>,
}

impl TokenCache {
    fn get(&mut self, key: &str, now: Instant) -> Option<String> {
        let entry = self.entries.shift_remove(key)?;
        if entry.expires_at <= now {
            return None;
        }
        let token = entry.token.clone();
        self.entries.insert(key.to_owned(), entry);
        Some(token)
    }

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
        let mut builder = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(root) = extra_root {
            builder = builder.add_root_certificate(root);
        }
        let client = builder.build()?;
        Ok(Self {
            app_id,
            private_key,
            slug,
            client,
            lookups: Arc::default(),
        })
    }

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
        let task = scarlett_runtime::background::spawn(async move {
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
        async move {
            match task.await {
                Ok(permission) => permission,
                Err(error) => {
                    tracing::error!(%error, "Collaborator lookup failed to join");
                    None
                }
            }
        }.boxed().shared()
    }

    async fn fetch_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &str,
    ) -> Option<String> {
        let parts = scarlett_runtime::github::rest::split_repo_full_name(repository)?;
        let path = scarlett_runtime::github::rest::collaborator_permission_path(&parts, login);
        let permission: CollaboratorPermission =
            self.installation_get(installation_id, &path).await?;
        Some(permission.permission)
    }

    pub(super) async fn authorized_installation(
        &self,
        credentials: (&str, &str),
        grant: (&str, &str, &str),
        endpoints: (&str, &str),
        id: u64,
    ) -> Option<(String, String, String)> {
        let (client, secret) = credentials;
        let (code, verifier, redirect) = grant;
        let (token_url, api_base) = endpoints;
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("client_id", client),
                ("client_secret", secret),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", redirect),
            ])
            .finish();
        let token: serde_json::Value = send_json(self.client.post(token_url)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)).await?;
        let bearer = token
            .get("access_token")?
            .as_str()
            .filter(|s| !s.is_empty())?;
        let app_id = self.app_id.parse::<u64>().ok()?;
        for page in 1..=50 {
            let request = github_get_at(
                &self.client,
                bearer,
                api_base,
                &format!("/user/installations?per_page=100&page={page}"),
            );
            let response = send_read(request).await.ok()?.error_for_status().ok()?;
            let next = has_next_page(&response);
            let body: serde_json::Value = read_json(response).await?;
            let rows = body.get("installations")?.as_array()?;
            if let Some(row) = rows.iter().find(|row| {
                row["id"] == id && row["app_id"] == app_id && row["suspended_at"].is_null()
            }) {
                let account = row.get("account")?;
                return Some((
                    id.to_string(),
                    account.get("login")?.as_str()?.to_owned(),
                    account.get("type")?.as_str()?.to_owned(),
                ));
            }
            if !next {
                break;
            }
        }
        None
    }

    pub(crate) async fn installation_get<T: DeserializeOwned>(
        &self,
        installation_id: f64,
        path: &str,
    ) -> Option<T> {
        let response = self.installation_response(installation_id, path).await?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return None;
        }
        read_json(response.error_for_status().ok()?).await
    }

    pub(crate) async fn installation_response(
        &self,
        installation_id: f64,
        path: &str,
    ) -> Option<reqwest::Response> {
        let key = js_number_string(installation_id);
        let token = self.installation_token(installation_id).await?;
        let response = send_read(github_get(&self.client, &token, path)).await.ok()?;
        if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Some(response);
        }
        {
            let mut cache = locked(&self.lookups.tokens);
            if cache.get(&key, Instant::now()).as_deref() == Some(token.as_str()) {
                cache.remove(&key);
            }
        }
        let refreshed = self.installation_token(installation_id).await?;
        let response = send_read(github_get(&self.client, &refreshed, path)).await.ok()?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            let mut cache = locked(&self.lookups.tokens);
            if cache.get(&key, Instant::now()).as_deref() == Some(refreshed.as_str()) {
                cache.remove(&key);
            }
        }
        Some(response)
    }

    pub(super) async fn repository_installation(&self, path: &str) -> Option<reqwest::Response> {
        github_get(
            &self.client,
            &self.app_jwt()?,
            &format!("{path}/installation"),
        )
        .send()
        .await
        .ok()
    }

    pub(crate) async fn installation_access_token(&self, installation_id: f64) -> Option<String> {
        self.installation_token(installation_id).await
    }

    async fn installation_token(&self, installation_id: f64) -> Option<String> {
        let key = js_number_string(installation_id);
        if let Some(token) = locked(&self.lookups.tokens).get(&key, Instant::now()) {
            return Some(token);
        }
        let jwt = self.app_jwt()?;
        let issued: InstallationToken = send_json(
            self.client
                .post(format!("{API_BASE}/app/installations/{key}/access_tokens"))
                .bearer_auth(jwt)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .header(reqwest::header::USER_AGENT, "scarlett-factory"),
        )
        .await?;
        let expiration = DateTime::parse_from_rfc3339(&issued.expires_at).ok()?;
        let remaining = (expiration.with_timezone(&Utc) - Utc::now()).to_std().ok()?;
        let usable = remaining.checked_sub(Duration::from_secs(30))?;
        if issued.token.is_empty() || usable.is_zero() {
            return None;
        }
        let expires_at = Instant::now() + usable.min(INSTALLATION_TOKEN_CACHE_TTL);
        locked(&self.lookups.tokens).insert(
            key,
            CachedToken {
                token: issued.token.clone(),
                expires_at,
            },
        );
        Some(issued.token)
    }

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

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn send_json<T: DeserializeOwned>(request: reqwest::RequestBuilder) -> Option<T> {
    read_json(request.send().await.ok()?.error_for_status().ok()?).await
}

pub(super) async fn read_json<T: DeserializeOwned>(mut response: reqwest::Response) -> Option<T> {
    const MAX_BODY: usize = 4 * 1024 * 1024;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BODY - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

pub(super) fn has_next_page(response: &reqwest::Response) -> bool {
    response.headers().get_all(reqwest::header::LINK).iter().any(|header| {
        header.to_str().is_ok_and(|link| link.split(',').any(|part| {
            part.split(';').skip(1).any(|param| param.trim() == "rel=\"next\"")
        }))
    })
}

pub(super) fn rate_limited(response: &reqwest::Response) -> bool {
    let headers = response.headers();
    response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
        || response.status() == reqwest::StatusCode::FORBIDDEN
            && (headers.contains_key(reqwest::header::RETRY_AFTER)
                || headers.get("x-ratelimit-remaining").is_some_and(|n| n == "0"))
}

pub(super) async fn send_read(request: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let retry = request.try_clone();
    let response = request.send().await;
    let delay = match &response {
        Ok(response) if rate_limited(response) => response.headers()
            .get(reqwest::header::RETRY_AFTER).and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok()).filter(|seconds| *seconds <= 1)
            .map(Duration::from_secs),
        Ok(response) if matches!(response.status().as_u16(), 502..=504) => Some(Duration::from_millis(100)),
        Err(error) if error.is_timeout() || error.is_connect() => Some(Duration::from_millis(100)),
        _ => None,
    };
    match (retry, delay) {
        (Some(retry), Some(delay)) => {
            drop(response);
            tokio::time::sleep(delay).await;
            retry.send().await
        }
        _ => response,
    }
}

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
