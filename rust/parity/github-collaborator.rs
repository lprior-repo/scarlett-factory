//! GitHub App collaborator lookup for author-gated webhooks: App JWT, installation token,
//! and `GET /repos/{repo}/collaborators/{login}/permission`. Any failure resolves to `None`,
//! which the sender gate treats as unauthorized, as the original's octokit path does.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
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

/// The GitHub App credentials the collaborator lookup signs with. Clones share one lookup cache.
#[derive(Clone)]
pub(crate) struct GithubAppAuth {
    app_id: String,
    private_key: String,
    pub(crate) slug: String,
    client: reqwest::Client,
    lookups: Arc<CollaboratorLookups>,
}

/// Successful collaborator answers and the lookups still running, keyed by
/// `installation:repository:login-lowercase`.
#[derive(Default)]
struct CollaboratorLookups {
    cache: Mutex<IndexMap<String, CachedPermission>>,
    in_flight: Mutex<HashMap<String, Shared<BoxFuture<'static, Option<String>>>>>,
    tokens: Mutex<HashMap<String, CachedToken>>,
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
            lookups: Arc::default(),
        })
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
            .get(format!("{API_BASE}{path}"))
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
    async fn installation_token(&self, installation_id: f64) -> Option<String> {
        let key = js_number_string(installation_id);
        if let Some(cached) = locked(&self.lookups.tokens)
            .get(&key)
            .filter(|cached| cached.expires_at > Instant::now())
        {
            return Some(cached.token.clone());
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
