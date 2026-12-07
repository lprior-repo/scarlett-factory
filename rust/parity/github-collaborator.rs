//! GitHub App collaborator lookup for author-gated webhooks: App JWT, installation token,
//! and `GET /repos/{repo}/collaborators/{login}/permission`. Any failure resolves to `None`,
//! which the sender gate treats as unauthorized, as the original's octokit path does.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use factory_github::js::js_number_string;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

const API_BASE: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const JWT_CLOCK_SKEW_SECS: u64 = 60;
const JWT_LIFETIME_SECS: u64 = 600;

/// The GitHub App credentials the collaborator lookup signs with.
pub(crate) struct GithubAppAuth {
    app_id: String,
    private_key: String,
    pub(crate) slug: String,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct InstallationToken {
    token: String,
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
        })
    }

    /// The collaborator's permission level on `repository` (`owner/name`), or `None`.
    pub(crate) async fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &str,
    ) -> Option<String> {
        let jwt = self.app_jwt()?;
        let token: InstallationToken = send_json(
            self.client
                .post(format!(
                    "{API_BASE}/app/installations/{}/access_tokens",
                    js_number_string(installation_id)
                ))
                .bearer_auth(jwt)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .header(reqwest::header::USER_AGENT, "scarlett-factory"),
        )
        .await?;
        let permission: CollaboratorPermission = send_json(
            self.client
                .get(format!(
                    "{API_BASE}/repos/{repository}/collaborators/{login}/permission"
                ))
                .bearer_auth(token.token)
                .header(reqwest::header::ACCEPT, "application/vnd.github+json")
                .header(reqwest::header::USER_AGENT, "scarlett-factory"),
        )
        .await?;
        Some(permission.permission)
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
