use axum::extract::Request;
use axum::http::{Extensions,HeaderMap,StatusCode,header,HeaderValue};
use axum::response::Response;
use rig_reqwest::reqwest;
use serde_json::{Value,json};
use url::Url;
use uuid::Uuid;
use super::{login,QueryParams};
use crate::launch_environment::operator_var;
use crate::units::oauth_random;
use crate::units::contract::principal::{hash_token,tokens_equal};

const STATE: &str = "__Host-scarlett_login";
#[derive(Clone)]
pub(super) struct Provider {
    pub authorize: Url, pub token: Url, pub profile: Url, pub client: String, pub secret: String,
    pub origin: String,
}

impl Provider {
    pub(super) fn configured(ext: &Extensions) -> Option<Self> {
        if let Some(provider) = ext.get::<Self>() { return Some(provider.clone()) }
        let endpoint = |key| Url::parse(&operator_var(key)?).ok().filter(|url|
            url.scheme()=="https" && url.has_host() && url.username().is_empty() && url.password().is_none()
            && url.fragment().is_none() && url.query().is_none());
        Some(Self {
            authorize: endpoint("SCARLETT_SSO_AUTHORIZE_URL")?, token: endpoint("SCARLETT_SSO_TOKEN_URL")?,
            profile: endpoint("SCARLETT_SSO_USERINFO_URL")?,
            client: operator_var("SCARLETT_SSO_CLIENT_ID").filter(|s| !s.is_empty())?,
            secret: operator_var("SCARLETT_SSO_CLIENT_SECRET").filter(|s| !s.is_empty())?,
            origin: endpoint("SCARLETT_PUBLIC_URL")?.origin().ascii_serialization(),
        })
    }
    fn callback(&self) -> String { format!("{}/api/auth/sso/callback",self.origin) }
    fn issuer(&self) -> String { json!([self.authorize.as_str(),self.token.as_str(),self.profile.as_str(),self.client,self.origin]).to_string() }
    fn target(&self, raw: &str) -> Option<Url> {
        if raw.contains(|c:char| c.is_control() || c=='\\') || raw.starts_with("//") { return None }
        let url = Url::parse(&self.origin).ok()?.join(raw).ok()?;
        (url.scheme()=="https" && url.origin().ascii_serialization()==self.origin
            && url.username().is_empty() && url.password().is_none()).then_some(url)
    }
}

fn denied(headers: &HeaderMap) -> Response {
    login::error(headers,StatusCode::BAD_REQUEST,"Invalid or expired sign-in request")
}

pub(super) async fn start(request: Request) -> Response {
    let headers = request.headers();
    let params = QueryParams::parse(request.uri().query());
    let target = match params.string("redirect_uri") {
        Ok(target) => target.unwrap_or("/"), Err(issue) => return super::invalid_query(&[issue],headers),
    };
    let Some(provider) = Provider::configured(request.extensions()) else {
        return login::error(headers,StatusCode::NOT_FOUND,"SSO not configured");
    };
    let Some(target) = provider.target(target) else { return denied(headers) };
    let Some(pool) = login::pool(request.extensions()) else { return login::unavailable(headers) };
    let Some(peer) = request.extensions().get::<crate::connection_metadata::ConnectionMetadata>() else {
        return login::unavailable(headers);
    };
    let bucket = format!("sso:{}:{}", provider.issuer(), peer.peer().ip());
    if !login::allowed(&bucket) { return login::error(headers,StatusCode::TOO_MANY_REQUESTS,"Too many login attempts") }
    if sqlx::query("DELETE FROM oauth_login_sessions WHERE provider='browser-sso' AND expires_at<=now()")
        .execute(pool).await.is_err() { return login::unavailable(headers) }
    let (state, verifier, challenge) = match oauth_random::random_uuid().and_then(|state| {
        oauth_random::pkce().map(|(verifier, challenge)| (state, verifier, challenge))
    }) {
        Ok(values) => values,
        Err(error) => return error.response(headers),
    };
    let pending = json!({"verifier":verifier,"target":target.as_str(),"issuer":provider.issuer()});
    if sqlx::query("INSERT INTO oauth_login_sessions(session_id,org_id,user_id,provider,kind,pending,expires_at,created_at)
        VALUES ($1,'browser','anonymous','browser-sso','authorization-code',$2,now()+interval '10 minutes',now())")
        .bind(hex::encode(hash_token(&state))).bind(pending).execute(pool).await.is_err() { return login::unavailable(headers) }
    let mut url = provider.authorize.clone();
    url.query_pairs_mut().extend_pairs([("response_type","code"),("scope","openid profile"),
        ("client_id",provider.client.as_str()),("redirect_uri",provider.callback().as_str()),
        ("state",&state),("code_challenge",&challenge),("code_challenge_method","S256")]);
    let Ok(location) = HeaderValue::from_str(url.as_str()) else { return login::unavailable(headers) };
    let mut response = StatusCode::FOUND.into_response();
    response.headers_mut().insert(header::LOCATION,location);
    response.headers_mut().insert(header::REFERRER_POLICY,HeaderValue::from_static("no-referrer"));
    if login::cookie(&mut response,STATE,&state,600).is_err() { return StatusCode::INTERNAL_SERVER_ERROR.into_response() }
    response
}

use axum::response::IntoResponse;
async fn read_json(request: reqwest::RequestBuilder) -> Option<Value> {
    let mut response = request.header(header::ACCEPT,"application/json").send().await.ok()?;
    if !response.status().is_success() { return None }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len()+chunk.len()>65536 { return None }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

async fn exchange(provider: &Provider, code: &str, verifier: &str) -> Option<String> {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10)).build().ok()?;
    let form = form_urlencoded::Serializer::new(String::new()).extend_pairs([
        ("grant_type","authorization_code"),("client_id",provider.client.as_str()),
        ("client_secret",&provider.secret),("code",code),("code_verifier",verifier),
        ("redirect_uri",provider.callback().as_str())]).finish();
    let token = read_json(client.post(provider.token.clone()).header(header::CONTENT_TYPE,"application/x-www-form-urlencoded").body(form)).await?;
    let access = token["access_token"].as_str().filter(|s| !s.is_empty())?;
    let profile = read_json(client.get(provider.profile.clone()).bearer_auth(access)).await?;
    profile["sub"].as_str().filter(|s| !s.is_empty() && s.len()<=255).map(str::to_owned)
}

pub(super) async fn complete(headers: &HeaderMap, extensions: &Extensions, provider: Provider, state: Option<&str>, code: Option<&str>) -> Response {
    let Some(pool) = login::pool(extensions) else { return login::unavailable(headers) };
    let Some(state) = state.filter(|s| s.len()==36) else { return denied(headers) };
    let mut cookies = headers.get_all(header::COOKIE).iter().filter_map(|h| h.to_str().ok())
        .flat_map(|s| s.split(';')).filter_map(|s| s.trim().split_once('='))
        .filter_map(|(key,value)| (key==STATE).then_some(value));
    if !cookies.next().is_some_and(|value| tokens_equal(value,state)) || cookies.next().is_some() { return denied(headers) }
    let issuer = provider.issuer();
    let state_key = hex::encode(hash_token(state));
    let pending = sqlx::query_scalar::<_,Value>("SELECT pending FROM oauth_login_sessions WHERE session_id=$1
        AND org_id='browser' AND user_id='anonymous' AND provider='browser-sso' AND kind='authorization-code'
        AND expires_at>now() AND pending->>'issuer'=$2")
        .bind(&state_key).bind(&issuer).fetch_optional(pool).await;
    let pending = match pending { Ok(Some(row)) => row, Ok(None) => return denied(headers), Err(_) => return login::unavailable(headers) };
    let (Some(code),Some(verifier),Some(target)) = (code,pending["verifier"].as_str(),pending["target"].as_str().and_then(|s| provider.target(s))) else { return denied(headers) };
    let Some(subject) = exchange(&provider,code,verifier).await else { return login::error(headers,StatusCode::BAD_GATEWAY,"Identity provider sign-in failed") };
    let claimed = sqlx::query("DELETE FROM oauth_login_sessions WHERE session_id=$1
        AND org_id='browser' AND user_id='anonymous' AND provider='browser-sso' AND kind='authorization-code'
        AND expires_at>now() AND pending->>'issuer'=$2")
        .bind(&state_key).bind(&issuer).execute(pool).await;
    match claimed { Ok(result) if result.rows_affected()==1 => {}, Ok(_) => return denied(headers), Err(_) => return login::unavailable(headers) }
    let account = match login::lookup(pool,&issuer,&subject).await {
        Ok(Some(account)) => account,
        Ok(None) if login::policy(extensions).signup => match login::register(pool,&issuer,&subject,Uuid::new_v4(),None).await {
            Ok(Some(account)) => account, _ => return login::unavailable(headers),
        },
        Ok(None) => return login::error(headers,StatusCode::FORBIDDEN,"Account registration disabled"),
        Err(_) => return login::unavailable(headers),
    };
    let mut response = login::signed_in(pool,account,headers).await;
    if !response.status().is_success() { return response }
    let Ok(location) = HeaderValue::from_str(target.as_str()) else { return denied(headers) };
    *response.status_mut() = StatusCode::FOUND;
    *response.body_mut() = axum::body::Body::empty();
    response.headers_mut().remove(header::CONTENT_LENGTH);
    response.headers_mut().insert(header::LOCATION,location);
    response.headers_mut().insert(header::REFERRER_POLICY,HeaderValue::from_static("no-referrer"));
    if login::cookie(&mut response,STATE,"",0).is_err() { return login::unavailable(headers) }
    response
}
