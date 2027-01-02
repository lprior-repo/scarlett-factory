use super::*;
use axum::http::header::COOKIE;
use crate::launch_environment::var;
use crate::units::{contract::principal::{hash_token, tokens_equal}, oauth_random::{RandomError, pkce, random_uuid}};

const COOKIE_NAME: &str = "__Host-scarlett_github_install";

#[derive(Clone)]
pub(in crate::units) struct GithubOAuth {
    pub(in crate::units) client: String,
    pub(in crate::units) secret: String,
    pub(in crate::units) token_url: String,
    pub(in crate::units) api_base: String,
}

impl GithubOAuth {
    fn configured(request: &Parts) -> Option<Self> {
        #[cfg(test)]
        if let Some(config) = request.extensions.get::<Self>() {
            return Some(config.clone());
        }
        let _ = request;
        Some(Self {
            client: var("GITHUB_APP_CLIENT_ID").filter(|s| !s.is_empty())?,
            secret: var("GITHUB_APP_CLIENT_SECRET").filter(|s| !s.is_empty())?,
            token_url: "https://github.com/login/oauth/access_token".into(),
            api_base: "https://api.github.com".into(),
        })
    }
}

pub(super) enum Callback {
    Authorize { url: url::Url, state: String },
    Installed { id: String, name: String, kind: String },
}

pub(super) fn set_cookie(response: &mut Response, state: &str, seconds: u64) -> Result<(), ()> {
    super::login::cookie(response, COOKIE_NAME, state, seconds)
}

pub(super) async fn start(storage: &ProjectReads, request: &Parts, identity: &crate::units::contract::ApiPrincipal, state: &str) -> Option<String> {
    let app = storage.github_app.as_ref()?;
    let config = GithubOAuth::configured(request)?;
    let redirect = redirect_uri(request)?;
    let mut url = url::Url::parse("https://github.com/apps/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().extend([app.slug.as_str(), "installations", "new"]);
    sqlx::query("DELETE FROM oauth_login_sessions WHERE provider='github' AND expires_at<=now()")
        .execute(&storage.pool).await.ok()?;
    sqlx::query("INSERT INTO oauth_login_sessions (session_id,org_id,user_id,provider,kind,pending,expires_at,created_at) VALUES ($1,$3,$4,'github','authorization-code',$2,now()+interval '10 minutes',now())")
        .bind(state_key(state)).bind(json!({"client":config.client,"slug":app.slug,"redirect":redirect}))
        .bind(identity.org_id()).bind(identity.user_id())
        .execute(&storage.pool).await.ok()?;
    url.query_pairs_mut().append_pair("state", state);
    Some(url.into())
}

fn redirect_uri(request: &Parts) -> Option<String> {
    let origin = crate::units::public_origin::trusted_origin(&request.headers)?;
    Some(format!("{origin}/auth/github/callback"))
}

fn state_key(state: &str) -> String {
    hex::encode(hash_token(state))
}

fn cookie_matches(request: &Parts, state: &str) -> bool {
    let mut cookies = request.headers.get_all(COOKIE).iter().filter_map(|h| h.to_str().ok())
        .flat_map(|s| s.split(';')).filter_map(|s| s.trim().split_once('='))
        .filter_map(|(key, value)| (key == COOKIE_NAME).then_some(value));
    cookies.next().is_some_and(|value| tokens_equal(value, state)) && cookies.next().is_none()
}

enum CallbackParams {
    Setup { state: String, id: u64 },
    Code { state: String, code: String },
}

fn params(query: &str) -> Option<CallbackParams> {
    if query.len() > 8192 { return None; }
    let mut state = None;
    let mut code = None;
    let mut id = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" if state.is_none() && value.len() == 36 => {
                state = Some(uuid::Uuid::parse_str(&value).ok()?.to_string());
            }
            "code" if code.is_none() && !value.is_empty() => code = Some(value.into_owned()),
            "installation_id" if id.is_none() => {
                id = Some(value.parse::<u64>().ok().filter(|n| (1..=9_007_199_254_740_991).contains(n))?);
            }
            "state" | "code" | "installation_id" | "error" => return None,
            _ => {}
        }
    }
    let state = state?;
    match (id, code) {
        (Some(id), None) => Some(CallbackParams::Setup { state, id }),
        (None, Some(code)) => Some(CallbackParams::Code { state, code }),
        _ => None,
    }
}

struct Flow<'a> {
    storage: &'a ProjectReads,
    identity: &'a crate::units::contract::ApiPrincipal,
    config: GithubOAuth,
    redirect: String,
    slug: &'a str,
}

impl Flow<'_> {
    async fn claim(&self, state: &str, authorization: bool) -> Option<serde_json::Value> {
        sqlx::query_scalar("DELETE FROM oauth_login_sessions WHERE session_id=$1 AND org_id=$6 AND user_id=$7 AND provider='github' AND kind='authorization-code' AND expires_at>now() AND pending->>'client'=$2 AND pending->>'slug'=$3 AND pending->>'redirect'=$4 AND (pending ? 'verifier')=$5 RETURNING pending")
            .bind(state_key(state)).bind(&self.config.client).bind(self.slug).bind(&self.redirect)
            .bind(authorization).bind(self.identity.org_id()).bind(self.identity.user_id())
            .fetch_optional(&self.storage.pool).await.ok()?
    }

    async fn authorize(&self, initial: &str, id: u64) -> Result<Option<Callback>, RandomError> {
        if self.claim(initial, false).await.is_none() {
            return Ok(None);
        }
        let state = random_uuid()?;
        let (verifier, challenge) = pkce()?;
        let pending = json!({"client":self.config.client,"slug":self.slug,"redirect":self.redirect,"installation":id,"verifier":verifier});
        let Ok(mut url) = url::Url::parse("https://github.com/login/oauth/authorize") else {
            return Ok(None);
        };
        if sqlx::query("INSERT INTO oauth_login_sessions (session_id,org_id,user_id,provider,kind,pending,expires_at,created_at) VALUES ($1,$3,$4,'github','authorization-code',$2,now()+interval '10 minutes',now())")
            .bind(state_key(&state)).bind(pending).bind(self.identity.org_id()).bind(self.identity.user_id())
            .execute(&self.storage.pool).await.is_err()
        {
            return Ok(None);
        }
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.config.client.as_str()), ("redirect_uri", self.redirect.as_str()),
            ("state", state.as_str()), ("code_challenge", challenge.as_str()), ("code_challenge_method", "S256"),
        ]);
        Ok(Some(Callback::Authorize { url, state }))
    }
}

pub(super) async fn complete(
    storage: &ProjectReads,
    request: &Parts,
    identity: &crate::units::contract::ApiPrincipal,
) -> Result<Option<Callback>, RandomError> {
    let Some(app) = storage.github_app.as_ref() else { return Ok(None) };
    let Some(params) = request.uri.query().and_then(params) else { return Ok(None) };
    let (Some(config), Some(redirect)) = (GithubOAuth::configured(request), redirect_uri(request)) else {
        return Ok(None);
    };
    let flow = Flow { storage, identity, config, redirect, slug: &app.slug };
    match params {
        CallbackParams::Setup { state, id } if cookie_matches(request, &state) => flow.authorize(&state, id).await,
        CallbackParams::Code { state, code } if cookie_matches(request, &state) => Ok(async {
            let pending = flow.claim(&state, true).await?;
            let (id, name, kind) = app.authorized_installation(
                (&flow.config.client, &flow.config.secret),
                (&code, pending["verifier"].as_str()?, &flow.redirect),
                (&flow.config.token_url, &flow.config.api_base),
                pending["installation"].as_u64()?,
            ).await?;
            Some(Callback::Installed { id, name, kind })
        }.await),
        _ => Ok(None),
    }
}
