use std::collections::HashMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use crate::slack::js::js_trim;
use crate::slack::links::encode_uri_component;

const SLACK_AUTHORIZE_URL: &str = "https://slack.com/openid/connect/authorize";
const SLACK_TOKEN_URL: &str = "https://slack.com/api/openid.connect.token";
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_base_url: String,
    pub ui_origin: Option<String>,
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
        let claims = decode_jwt_payload(&id_token)?;
        let expires_at_ms = match claims.get("exp") {
            Some(Value::Number(exp)) => exp.to_string().parse::<f64>().ok().map(|exp| exp * 1000.0),
            _ => None,
        };
        let trusted = claim_str(&claims, "iss") == Some("https://slack.com")
            && claim_str(&claims, "aud") == Some(oidc.client_id.as_str())
            && expires_at_ms.is_some_and(|expires_at| expires_at > now_ms);
        trusted.then_some(claims)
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

fn decode_jwt_payload(jwt: &str) -> Option<Map<String, Value>> {
    let payload = jwt
        .split('.')
        .nth(1)
        .filter(|segment| !segment.is_empty())?;
    let text = String::from_utf8_lossy(&decode_base64_lenient(payload)).into_owned();
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn decode_base64_lenient(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.chars() {
        let sextet = match ch {
            'A'..='Z' => u32::from(ch) - u32::from('A'),
            'a'..='z' => u32::from(ch) - u32::from('a') + 26,
            '0'..='9' => u32::from(ch) - u32::from('0') + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' => break,
            _ => continue,
        };
        buffer = (buffer << 6) | sextet;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    out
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
