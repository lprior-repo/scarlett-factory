use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use ring::signature::{self, RsaPublicKeyComponents};
use serde_json::{Map, Value, json};

use crate::slack::js::js_trim;
use crate::slack::links::encode_uri_component;

const SLACK_AUTHORIZE_URL: &str = "https://slack.com/openid/connect/authorize";
const SLACK_TOKEN_URL: &str = "https://slack.com/api/openid.connect.token";
const SLACK_JWKS_URL: &str = "https://slack.com/openid/connect/keys";
const OIDC_CALLBACK_PATH: &str = "/connect/slack/oidc/callback";
pub const SLACK_TOKEN_TIMEOUT_MS: u64 = 10_000;
const STATE_REPLAY_WINDOW_MS: f64 = 600_000.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenant {
    pub user_id: String,
    pub org_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedState {
    pub user_id: String,
    pub org_id: Option<String>,
    pub nonce: String,
    pub factory_project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLink {
    pub platform: String,
    pub external_team_id: String,
    pub external_user_id: String,
    pub external_team_name: Option<String>,
    pub external_user_name: Option<String>,
    pub default_factory_project_id: Option<String>,
    pub linked_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAccountLink {
    pub platform: String,
    pub external_team_id: String,
    pub external_user_id: String,
    pub org_id: Option<String>,
    pub user_id: String,
    pub external_team_name: Option<String>,
    pub external_user_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetDefaultFactory {
    pub user_id: String,
    pub platform: Value,
    pub external_team_id: Value,
    pub external_user_id: Value,
    pub factory_project_id: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteAccountLink {
    pub user_id: String,
    pub platform: Value,
    pub external_team_id: Value,
    pub external_user_id: Value,
}

#[derive(Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_base_url: String,
    pub ui_origin: Option<String>,
}

impl std::fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"[redacted]")
            .field("redirect_base_url", &self.redirect_base_url)
            .field("ui_origin", &self.ui_origin)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TokenHttpResponse {
    pub ok: bool,
    pub json: Option<Value>,
}

pub trait RequestAuth {
    fn ensure_user(&self) -> Result<(), StoreError>;
    fn tenant(&self) -> Option<Tenant>;
}

pub trait TenantStateSigner {
    fn sign(&self, org_id: &str, user_id: &str, factory_project_id: Option<&str>) -> String;
    fn verify(&self, state: Option<&str>) -> Option<VerifiedState>;
}

pub trait AccountLinkStore {
    fn save_account_link(&self, link: &SaveAccountLink) -> Result<AccountLink, StoreError>;
    fn set_default_factory(&self, update: &SetDefaultFactory) -> Result<bool, StoreError>;
    fn list_account_links_for_user(&self, user_id: &str) -> Result<Vec<AccountLink>, StoreError>;
    fn delete_account_link_for_user(&self, link: &DeleteAccountLink) -> Result<bool, StoreError>;
}

pub trait ProjectDirectory {
    fn get(&self, org_id: &str, id: &Value) -> Result<bool, StoreError>;
    fn list_ids(&self, org_id: &str) -> Result<Vec<String>, StoreError>;
}

pub trait TokenEndpoint {
    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        timeout_ms: u64,
    ) -> Result<TokenHttpResponse, StoreError>;

    fn get_json(&self, _url: &str, _timeout_ms: u64) -> Result<Option<Value>, StoreError> {
        Ok(None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Patch,
    Delete,
}

#[derive(Debug, Clone, Copy)]
pub struct Request<'r> {
    pub method: Method,
    pub path: &'r str,
    pub query: &'r HashMap<String, String>,
    pub body: Option<&'r Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Redirect(String),
    Json { status: u16, body: Value },
}

pub struct SlackConnect<'a> {
    auth: &'a dyn RequestAuth,
    accounts: &'a dyn AccountLinkStore,
    signer: Option<&'a dyn TenantStateSigner>,
    tokens: &'a dyn TokenEndpoint,
    projects: Option<&'a dyn ProjectDirectory>,
    oidc: Option<OidcConfig>,
    consumed_nonces: Arc<Mutex<HashMap<String, f64>>>,
}

impl<'a> SlackConnect<'a> {
    pub fn new(
        auth: &'a dyn RequestAuth,
        accounts: &'a dyn AccountLinkStore,
        signer: Option<&'a dyn TenantStateSigner>,
        tokens: &'a dyn TokenEndpoint,
        projects: Option<&'a dyn ProjectDirectory>,
        oidc: Option<OidcConfig>,
    ) -> Self {
        Self {
            auth,
            accounts,
            signer,
            tokens,
            projects,
            oidc,
            consumed_nonces: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn new_with_shared_nonces(
        auth: &'a dyn RequestAuth,
        accounts: &'a dyn AccountLinkStore,
        signer: Option<&'a dyn TenantStateSigner>,
        tokens: &'a dyn TokenEndpoint,
        projects: Option<&'a dyn ProjectDirectory>,
        oidc: Option<OidcConfig>,
        consumed_nonces: Arc<Mutex<HashMap<String, f64>>>,
    ) -> Self {
        Self {
            auth,
            accounts,
            signer,
            tokens,
            projects,
            oidc,
            consumed_nonces,
        }
    }

    pub fn handle(
        &mut self,
        request: &Request<'_>,
        now_ms: f64,
    ) -> Result<Option<Reply>, StoreError> {
        let reply = match (request.method, request.path) {
            (Method::Get, "/connect/slack") => {
                Reply::Redirect(format!("{}/settings/connections", self.ui_origin()))
            }
            (Method::Get, "/connect/slack/oidc/start") => self.oidc_start(request.query)?,
            (Method::Get, OIDC_CALLBACK_PATH) => self.oidc_callback(request.query, now_ms)?,
            (Method::Get, "/web/channel-accounts") => self.list_accounts()?,
            (Method::Delete, "/web/channel-accounts") => self.delete_account(request.body)?,
            (Method::Patch, "/web/channel-accounts/default-factory") => {
                self.set_default_factory(request.body)?
            }
            _ => return Ok(None),
        };
        Ok(Some(reply))
    }

    fn ui_origin(&self) -> &str {
        let raw = self
            .oidc
            .as_ref()
            .and_then(|oidc| oidc.ui_origin.as_deref())
            .unwrap_or("");
        trim_one_trailing_slash(raw)
    }

    fn oidc_enabled(&self) -> Option<(&OidcConfig, &'a dyn TenantStateSigner)> {
        Some((self.oidc.as_ref()?, self.signer?))
    }

    fn error_redirect(&self) -> Reply {
        Reply::Redirect(format!("{}/?slack=error", self.ui_origin()))
    }

    fn oidc_start(&self, query: &HashMap<String, String>) -> Result<Reply, StoreError> {
        let Some((oidc, signer)) = self.oidc_enabled() else {
            return Ok(self.error_redirect());
        };
        let factory = query
            .get("factoryId")
            .map(|raw| js_trim(raw))
            .filter(|trimmed| !trimmed.is_empty());
        let start_path = match factory {
            Some(id) => format!(
                "/connect/slack/oidc/start?factoryId={}",
                encode_uri_component(id)
            ),
            None => "/connect/slack/oidc/start".to_owned(),
        };
        self.auth.ensure_user()?;
        let Some(tenant) = self.auth.tenant() else {
            return Ok(Reply::Redirect(format!(
                "/auth/login?returnTo={}",
                encode_uri_component(&start_path)
            )));
        };
        let state = signer.sign(
            tenant.org_id.as_deref().unwrap_or(""),
            &tenant.user_id,
            factory,
        );
        let redirect_uri = oidc_redirect_uri(oidc);
        let params = form_encode(&[
            ("response_type", "code"),
            ("scope", "openid profile"),
            ("client_id", oidc.client_id.as_str()),
            ("state", state.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
        ]);
        Ok(Reply::Redirect(format!("{SLACK_AUTHORIZE_URL}?{params}")))
    }

    fn oidc_callback(
        &mut self,
        query: &HashMap<String, String>,
        now_ms: f64,
    ) -> Result<Reply, StoreError> {
        let error = self.error_redirect();
        let (Some(oidc), Some(signer)) = (self.oidc.as_ref(), self.signer) else {
            return Ok(error);
        };
        let verified = signer.verify(query.get("state").map(String::as_str));
        let code = query.get("code").filter(|code| !code.is_empty());
        let (Some(state), Some(code)) = (verified, code) else {
            return Ok(error);
        };
        let nonce_consumed = {
            let mut consumed_nonces = self
                .consumed_nonces
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            consume_nonce(&mut consumed_nonces, &state.nonce, now_ms)
        };
        if !nonce_consumed {
            return Ok(error);
        }
        let Some(claims) = self.exchange_id_token_claims(oidc, code, now_ms) else {
            return Ok(error);
        };
        let (Some(team_id), Some(slack_user_id)) = (
            claim_str(&claims, "https://slack.com/team_id"),
            claim_str(&claims, "https://slack.com/user_id"),
        ) else {
            return Ok(error);
        };
        self.finish_oidc_connect(&state, &claims, team_id, slack_user_id)
    }

    fn finish_oidc_connect(
        &self,
        state: &VerifiedState,
        claims: &Map<String, Value>,
        team_id: &str,
        slack_user_id: &str,
    ) -> Result<Reply, StoreError> {
        let org_id = state.org_id.as_deref().filter(|org| !org.is_empty());
        let link = self.accounts.save_account_link(&SaveAccountLink {
            platform: "slack".to_owned(),
            external_team_id: team_id.to_owned(),
            external_user_id: slack_user_id.to_owned(),
            org_id: org_id.map(str::to_owned),
            user_id: state.user_id.clone(),
            external_team_name: claim_str(claims, "https://slack.com/team_name").map(str::to_owned),
            external_user_name: claim_str(claims, "name").map(str::to_owned),
        })?;

        if let (Some(projects), Some(org)) = (self.projects, org_id) {
            let _ = default_factory_on_connect(
                self.accounts,
                projects,
                org,
                &link,
                &state.user_id,
                team_id,
                slack_user_id,
            );
        }

        let success_path = match state
            .factory_project_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            Some(id) => format!(
                "/factories/{}/settings/connections/slack",
                encode_uri_component(id)
            ),
            None => "/settings/connections".to_owned(),
        };
        Ok(Reply::Redirect(format!(
            "{}{success_path}?slack=connected",
            self.ui_origin()
        )))
    }

    fn exchange_id_token_claims(
        &self,
        oidc: &OidcConfig,
        code: &str,
        now_ms: f64,
    ) -> Option<Map<String, Value>> {
        let redirect_uri = oidc_redirect_uri(oidc);
        let form = [
            ("client_id", oidc.client_id.as_str()),
            ("client_secret", oidc.client_secret.as_str()),
            ("code", code),
            ("redirect_uri", redirect_uri.as_str()),
        ];
        let response = self
            .tokens
            .post_form(SLACK_TOKEN_URL, &form, SLACK_TOKEN_TIMEOUT_MS)
            .ok()?;
        let id_token = match response.json {
            Some(body) if response.ok && is_truthy(body.get("ok")) => body
                .get("id_token")
                .and_then(Value::as_str)
                .map(str::to_owned),
            _ => None,
        }?;
        let jwks = self
            .tokens
            .get_json(SLACK_JWKS_URL, SLACK_TOKEN_TIMEOUT_MS)
            .ok()??;
        verify_slack_id_token(&id_token, oidc, now_ms, &jwks)
    }

    fn list_accounts(&self) -> Result<Reply, StoreError> {
        self.auth.ensure_user()?;
        let Some(tenant) = self.auth.tenant() else {
            return Ok(unauthorized());
        };
        let accounts = self
            .accounts
            .list_account_links_for_user(&tenant.user_id)?
            .iter()
            .map(account_json)
            .collect::<Vec<_>>();
        Ok(Reply::Json {
            status: 200,
            body: json!({ "accounts": accounts, "canConnect": self.oidc_enabled().is_some() }),
        })
    }

    fn delete_account(&self, body: Option<&Value>) -> Result<Reply, StoreError> {
        self.auth.ensure_user()?;
        let Some(tenant) = self.auth.tenant() else {
            return Ok(unauthorized());
        };
        let (Some(platform), Some(external_team_id), Some(external_user_id)) = (
            truthy_field(body, "platform"),
            truthy_field(body, "externalTeamId"),
            truthy_field(body, "externalUserId"),
        ) else {
            return Ok(bad_request(
                "platform, externalTeamId and externalUserId are required",
            ));
        };
        let deleted = self
            .accounts
            .delete_account_link_for_user(&DeleteAccountLink {
                user_id: tenant.user_id,
                platform,
                external_team_id,
                external_user_id,
            })?;
        Ok(Reply::Json {
            status: 200,
            body: json!({ "deleted": deleted }),
        })
    }

    fn set_default_factory(&self, body: Option<&Value>) -> Result<Reply, StoreError> {
        self.auth.ensure_user()?;
        let Some(tenant) = self.auth.tenant() else {
            return Ok(unauthorized());
        };
        let (Some(platform), Some(external_team_id), Some(external_user_id)) = (
            truthy_field(body, "platform"),
            truthy_field(body, "externalTeamId"),
            truthy_field(body, "externalUserId"),
        ) else {
            return Ok(bad_request(
                "platform, externalTeamId, externalUserId and factoryProjectId (nullable) are required",
            ));
        };
        let Some(factory_project_id) = body.and_then(|body| body.get("factoryProjectId")).cloned()
        else {
            return Ok(bad_request(
                "platform, externalTeamId, externalUserId and factoryProjectId (nullable) are required",
            ));
        };
        if !factory_project_id.is_null() {
            let Some(projects) = self.projects else {
                return Ok(bad_request("factory routing is not configured"));
            };
            let org_id = tenant.org_id.as_deref().unwrap_or("");
            if !projects.get(org_id, &factory_project_id)? {
                return Ok(bad_request("unknown factory"));
            }
        }
        let updated = self.accounts.set_default_factory(&SetDefaultFactory {
            user_id: tenant.user_id,
            platform,
            external_team_id,
            external_user_id,
            factory_project_id,
        })?;
        Ok(Reply::Json {
            status: 200,
            body: json!({ "updated": updated }),
        })
    }
}

fn default_factory_on_connect(
    accounts: &dyn AccountLinkStore,
    projects: &dyn ProjectDirectory,
    org_id: &str,
    link: &AccountLink,
    user_id: &str,
    team_id: &str,
    slack_user_id: &str,
) -> Result<(), StoreError> {
    let current_is_valid = match link
        .default_factory_project_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        Some(id) => projects.get(org_id, &Value::String(id.to_owned()))?,
        None => false,
    };
    if current_is_valid {
        return Ok(());
    }
    if let [only] = projects.list_ids(org_id)?.as_slice() {
        accounts.set_default_factory(&SetDefaultFactory {
            user_id: user_id.to_owned(),
            platform: Value::String("slack".to_owned()),
            external_team_id: Value::String(team_id.to_owned()),
            external_user_id: Value::String(slack_user_id.to_owned()),
            factory_project_id: Value::String(only.clone()),
        })?;
    }
    Ok(())
}

fn oidc_redirect_uri(oidc: &OidcConfig) -> String {
    format!(
        "{}{OIDC_CALLBACK_PATH}",
        trim_one_trailing_slash(&oidc.redirect_base_url)
    )
}

fn trim_one_trailing_slash(raw: &str) -> &str {
    raw.strip_suffix('/').unwrap_or(raw)
}

fn consume_nonce(seen: &mut HashMap<String, f64>, nonce: &str, now_ms: f64) -> bool {
    seen.retain(|_, expires_at| *expires_at > now_ms);
    if seen.contains_key(nonce) {
        return false;
    }
    seen.insert(nonce.to_owned(), now_ms + STATE_REPLAY_WINDOW_MS);
    true
}

fn account_json(link: &AccountLink) -> Value {
    let mut out = Map::new();
    out.insert("platform".to_owned(), json!(link.platform));
    out.insert("externalTeamId".to_owned(), json!(link.external_team_id));
    out.insert("externalUserId".to_owned(), json!(link.external_user_id));
    if let Some(name) = &link.external_team_name {
        out.insert("externalTeamName".to_owned(), json!(name));
    }
    if let Some(name) = &link.external_user_name {
        out.insert("externalUserName".to_owned(), json!(name));
    }
    out.insert(
        "defaultFactoryProjectId".to_owned(),
        json!(link.default_factory_project_id),
    );
    out.insert("linkedAt".to_owned(), json!(link.linked_at));
    Value::Object(out)
}

fn unauthorized() -> Reply {
    Reply::Json {
        status: 401,
        body: json!({ "error": "unauthorized" }),
    }
}

fn bad_request(message: &str) -> Reply {
    Reply::Json {
        status: 400,
        body: json!({ "error": message }),
    }
}

fn truthy_field(body: Option<&Value>, key: &str) -> Option<Value> {
    body?
        .get(key)
        .filter(|value| is_truthy(Some(*value)))
        .cloned()
}

fn claim_str<'c>(claims: &'c Map<String, Value>, key: &str) -> Option<&'c str> {
    claims.get(key).and_then(Value::as_str)
}

fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

fn verify_slack_id_token(
    jwt: &str,
    oidc: &OidcConfig,
    now_ms: f64,
    jwks: &Value,
) -> Option<Map<String, Value>> {
    let mut segments = jwt.split('.');
    let header_segment = segments.next()?;
    let claims_segment = segments.next()?;
    let signature_segment = segments.next()?;
    if segments.next().is_some() || header_segment.is_empty() || claims_segment.is_empty() {
        return None;
    }
    let base64url = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header: Value = serde_json::from_slice(&base64url.decode(header_segment).ok()?).ok()?;
    if header.get("alg")?.as_str()? != "RS256" {
        return None;
    }
    let kid = header.get("kid")?.as_str()?;
    let keys = jwks.get("keys")?.as_array()?;
    let jwk = keys.iter().find(|key| {
        key.get("kid").and_then(Value::as_str) == Some(kid)
            && !kid.is_empty()
            && key.get("kty").and_then(Value::as_str) == Some("RSA")
            && key
                .get("use")
                .and_then(Value::as_str)
                .is_none_or(|usage| usage == "sig")
            && key
                .get("alg")
                .and_then(Value::as_str)
                .is_none_or(|alg| alg == "RS256")
            && key
                .get("key_ops")
                .and_then(Value::as_array)
                .is_none_or(|ops| ops.iter().any(|op| op.as_str() == Some("verify")))
    })?;
    let modulus = base64url.decode(jwk.get("n")?.as_str()?).ok()?;
    let exponent = base64url.decode(jwk.get("e")?.as_str()?).ok()?;
    let signature = base64url.decode(signature_segment).ok()?;
    let signed = format!("{header_segment}.{claims_segment}");
    RsaPublicKeyComponents {
        n: &modulus,
        e: &exponent,
    }
    .verify(
        &signature::RSA_PKCS1_2048_8192_SHA256,
        signed.as_bytes(),
        &signature,
    )
    .ok()?;

    let claims: Map<String, Value> =
        serde_json::from_slice(&base64url.decode(claims_segment).ok()?).ok()?;
    if claim_str(&claims, "iss") != Some("https://slack.com") {
        return None;
    }
    let audiences = match claims.get("aud")? {
        Value::String(aud) => vec![aud.as_str()],
        Value::Array(auds) => auds.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    if !audiences.contains(&oidc.client_id.as_str()) {
        return None;
    }
    if audiences.len() > 1 && claim_str(&claims, "azp") != Some(oidc.client_id.as_str()) {
        return None;
    }
    let now_secs = now_ms / 1000.0;
    let exp = claims.get("exp")?.as_f64()?;
    let iat = claims.get("iat")?.as_f64()?;
    if !now_secs.is_finite()
        || !exp.is_finite()
        || !iat.is_finite()
        || exp <= now_secs
        || iat > now_secs
        || claims
            .get("nbf")
            .is_some_and(|nbf| nbf.as_f64().is_none_or(|nbf| nbf > now_secs))
        || !claim_str(&claims, "sub").is_some_and(|sub| !sub.is_empty())
    {
        return None;
    }
    Some(claims)
}

#[cfg(test)]
mod oidc_token_tests {
    use super::*;

    fn oidc() -> OidcConfig {
        OidcConfig {
            client_id: "cid".to_owned(),
            client_secret: String::new(),
            redirect_base_url: "https://app.example".to_owned(),
            ui_origin: None,
        }
    }

    fn unsigned_token(header: Value, claims: Value) -> String {
        let encoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        format!(
            "{}.{}.{}",
            encoder.encode(header.to_string()),
            encoder.encode(claims.to_string()),
            ""
        )
    }

    const MODULUS: &str = "rxlAuwOO8JMsgVrTvE-ljCW0o095FSRfPAMt5MBh1EcfZu3CwFmdEy1_6B4Cg9owTt5CW88KjaPUfyH2s9eNdQyoW52jyW2M5kWd2ULz92hzJIHWXn64KKqhUMbqHbBq3eEgNdc-kwddsn0ixQzY5XysROMEbwLPWlPTWjoIKXiDxiuRG1lfEpVl3DQ5ztJ1yeKJADJm1uZBd25lv8E1KcgUdBMRI_bH1MdYBgPPQw3BjgFm_dzkV5Avk2LZ1p1yhj4ewnw2MJ2eB5Wa6DaVoMZjYOE8DIsWw-eLO1fFA09IZ1MMDbyxPGS-9i5DWT4vNuxq8xiEG8wBheSvPqVFMw";
    const TEST_JWT_HEX: &str = "65794a68624763694f694a53557a49314e694973496d74705a434936496e526c63335174613256354969776964486c77496a6f69536c6455496e302e65794a7063334d694f694a6f64485277637a6f764c334e7359574e724c6d4e7662534973496d46315a434936496d4e705a434973496e4e3159694936496c55784969776961574630496a6f784f4441774d4441774d4441774c434a6c654841694f6a45344d4441774d4441324d444173496d68306448427a4f6938766332786859327375593239744c33526c59573166615751694f694a554d534973496d68306448427a4f6938766332786859327375593239744c33567a5a584a66615751694f694a564d534a392e504932365844333256353449564c456466314f3779326957524e54786f58544c35486754544c6a3645667957376e5f68634f6759434d6a4d354c34474a3262755772355361775759345162336441384f5758437466356b456c6a4e6a72454255524a4f524a66644a5050513748555775547a697a5a344a394f5f51466567535a48644b4561735a6b6d715833396131412d645763446c387569416c5f7a47505438344a6575307872524e43314a6f587a364e315748597745765159444943595656665a6c703363796a396e492d346a63586975463256487a4c67786155722d61545333502d56695033763064397064597152744d4a494570326633397238456b66755a7757623176414a437a70796b4f6767377055744a576f34456d556c54366c59514a554d57413676556b4f4a6c573757674d316664666a3348306c6e4a66374e4f565a6a475453586f6b4f4366316d4f38786c41";

    fn jwks(kid: &str, modulus: &str) -> Value {
        json!({"keys": [{"kty":"RSA","use":"sig","alg":"RS256","kid":kid,"n":modulus,"e":"AQAB"}]})
    }

    fn signed_token() -> String {
        let bytes = (0..TEST_JWT_HEX.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&TEST_JWT_HEX[index..index + 2], 16).expect("JWT hex"))
            .collect::<Vec<_>>();
        String::from_utf8(bytes).expect("JWT is UTF-8")
    }

    #[test]
    fn accepts_valid_slack_rs256_jwt() {
        assert!(
            verify_slack_id_token(
                &signed_token(),
                &oidc(),
                1_800_000_000_000.0,
                &jwks("test-key", MODULUS)
            )
            .is_some()
        );
    }

    #[test]
    fn rejects_unsigned_tampered_and_wrong_key_tokens() {
        let token = signed_token();
        let segments = token.split('.').collect::<Vec<_>>();
        let unsigned = format!("{}.{}.", segments[0], segments[1]);
        assert!(
            verify_slack_id_token(
                &unsigned,
                &oidc(),
                1_800_000_000_000.0,
                &jwks("test-key", MODULUS)
            )
            .is_none()
        );

        let decoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let claims = String::from_utf8(decoder.decode(segments[1]).expect("claims base64"))
            .expect("claims UTF-8");
        let tampered_claims =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.replace("U1", "U2"));
        let tampered = format!("{}.{}.{}", segments[0], tampered_claims, segments[2]);
        assert!(
            verify_slack_id_token(
                &tampered,
                &oidc(),
                1_800_000_000_000.0,
                &jwks("test-key", MODULUS)
            )
            .is_none()
        );

        assert!(
            verify_slack_id_token(
                &token,
                &oidc(),
                1_800_000_000_000.0,
                &jwks("other-key", MODULUS)
            )
            .is_none()
        );
        assert!(
            verify_slack_id_token(
                &token,
                &oidc(),
                1_800_000_000_000.0,
                &jwks("test-key", "AQAB")
            )
            .is_none()
        );
    }

    #[test]
    fn rejects_wrong_algorithm_and_oidc_claims() {
        let token = signed_token();
        let segments = token.split('.').collect::<Vec<_>>();
        let decoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let encoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let bad_header = encoder.encode(r#"{"alg":"HS256","kid":"test-key","typ":"JWT"}"#);
        assert!(
            verify_slack_id_token(
                &format!("{bad_header}.{}.{}", segments[1], segments[2]),
                &oidc(),
                1_800_000_000_000.0,
                &jwks("test-key", MODULUS)
            )
            .is_none()
        );

        for claims in [
            String::from_utf8(decoder.decode(segments[1]).expect("claims base64"))
                .unwrap()
                .replace("https://slack.com", "https://attacker.example"),
            String::from_utf8(decoder.decode(segments[1]).expect("claims base64"))
                .unwrap()
                .replace("\"cid\"", "\"other-client\""),
            String::from_utf8(decoder.decode(segments[1]).expect("claims base64"))
                .unwrap()
                .replace("1800000600", "1799999999"),
        ] {
            let changed = encoder.encode(claims);
            assert!(
                verify_slack_id_token(
                    &format!("{}.{}.{}", segments[0], changed, segments[2]),
                    &oidc(),
                    1_800_000_000_000.0,
                    &jwks("test-key", MODULUS)
                )
                .is_none()
            );
        }
    }
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", form_component(key), form_component(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn form_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}
