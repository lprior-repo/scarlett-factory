use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use ring::hmac;
use scarlett_runtime::slack::connect::{
    AccountLink, AccountLinkStore, DeleteAccountLink, Method as ConnectMethod, OidcConfig,
    ProjectDirectory, Reply, Request as ConnectRequest, RequestAuth as ConnectAuth,
    SaveAccountLink, SetDefaultFactory, SlackConnect, StoreError, Tenant, TenantStateSigner,
    TokenEndpoint, TokenHttpResponse, VerifiedState,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{ProjectReads, factory_request_auth, factory_request_gate, native_json};

const BODY_LIMIT: usize = 64 * 1024;
static NONCES: LazyLock<Arc<Mutex<HashMap<String, f64>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));

pub(super) async fn channel_accounts(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD) && slack_oidc_config().is_none() {
        return native_json(
            StatusCode::OK,
            json!({"accounts":[],"canConnect":false,"reason":"not_registered"}),
            request.headers(),
        );
    }
    if request.method() != Method::GET && request.method() != Method::DELETE {
        return factory_request_gate::not_found(&request);
    }
    run_connect(&storage, request).await
}
pub(super) async fn default_factory(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::PATCH {
        return factory_request_gate::not_found(&request);
    }
    run_connect(&storage, request).await
}
pub(super) async fn connect(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    run_connect(&storage, request).await
}
pub(super) async fn oidc_start(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    run_connect(&storage, request).await
}
pub(super) async fn oidc_callback(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    run_connect(&storage, request).await
}
pub(super) async fn status(
    Extension(_storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    let enabled = slack_oidc_config().is_some();
    native_json(
        StatusCode::OK,
        json!({"enabled":enabled,"configured":enabled,"oidcConfigured":enabled}),
        request.headers(),
    )
}

async fn run_connect(storage: &ProjectReads, request: Request) -> Response {
    let Ok(auth) = factory_request_auth::resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let (parts, incoming_body) = request.into_parts();
    let body_bytes = if parts.method == Method::PATCH || parts.method == Method::DELETE {
        match to_bytes(incoming_body, BODY_LIMIT).await {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                return native_json(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({"error":"request body too large"}),
                    &parts.headers,
                );
            }
        }
    } else {
        None
    };
    let query = parts
        .uri
        .query()
        .map(|query| {
            form_urlencoded::parse(query.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let body = body_bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    let method = match parts.method {
        Method::GET => ConnectMethod::Get,
        Method::PATCH => ConnectMethod::Patch,
        Method::DELETE => ConnectMethod::Delete,
        _ => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"not_found"}),
                &parts.headers,
            );
        }
    };
    let path = parts.uri.path().to_owned();
    let tenant = Some(Tenant {
        user_id: auth.user_id,
        org_id: Some(auth.org_id),
    });
    let pool = storage.pool.clone();
    let result = tokio::task::spawn_blocking(move || {
        let auth_adapter = NativeAuth { tenant };
        let accounts = PgAccounts { pool: pool.clone() };
        let projects = PgProjects { pool };
        let signer = StateSigner::configured();
        let mut connect = SlackConnect::new_with_shared_nonces(
            &auth_adapter,
            &accounts,
            signer.as_ref().map(|s| s as &dyn TenantStateSigner),
            &SlackTokens,
            Some(&projects),
            slack_oidc_config(),
            Arc::clone(&NONCES),
        );
        let req = ConnectRequest {
            method,
            path: &path,
            query: &query,
            body: body.as_ref(),
        };
        connect.handle(&req, chrono::Utc::now().timestamp_millis() as f64)
    })
    .await;
    match result {
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal server error"}),
            &parts.headers,
        ),
        Ok(result) => match result {
            Ok(Some(reply)) => connect_reply(reply, &parts.headers),
            Ok(None) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"not_found"}),
                &parts.headers,
            ),
            Err(error) => {
                tracing::warn!(?error, "Slack account route failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"internal server error"}),
                    &parts.headers,
                )
            }
        },
    }
}
fn connect_reply(reply: Reply, headers: &HeaderMap) -> Response {
    match reply {
        Reply::Redirect(location) => {
            let mut response = StatusCode::FOUND.into_response();
            if let Ok(value) = axum::http::HeaderValue::from_str(&location) {
                response
                    .headers_mut()
                    .insert(axum::http::header::LOCATION, value);
            }
            response
        }
        Reply::Json { status, body } => native_json(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body,
            headers,
        ),
    }
}
fn slack_oidc_config() -> Option<OidcConfig> {
    let client_id = crate::launch_environment::var("SLACK_CLIENT_ID")?;
    let client_secret = crate::launch_environment::var("SLACK_CLIENT_SECRET")?;
    let redirect_base_url = crate::launch_environment::var("SLACK_OIDC_REDIRECT_BASE_URL")?;
    let public_url = crate::launch_environment::var("SCARLETT_PUBLIC_URL")
        .or_else(|| crate::launch_environment::var("SCARLETT_BASE_URL"));
    (!client_id.is_empty() && !client_secret.is_empty() && !redirect_base_url.is_empty()).then_some(
        OidcConfig {
            client_id,
            client_secret,
            redirect_base_url,
            ui_origin: public_url,
        },
    )
}

struct NativeAuth {
    tenant: Option<Tenant>,
}
impl ConnectAuth for NativeAuth {
    fn ensure_user(&self) -> Result<(), StoreError> {
        if self.tenant.is_some() {
            Ok(())
        } else {
            Err(StoreError("unauthorized".into()))
        }
    }
    fn tenant(&self) -> Option<Tenant> {
        self.tenant.clone()
    }
}
struct StateSigner {
    key: hmac::Key,
}
impl StateSigner {
    fn configured() -> Option<Self> {
        let secret = crate::launch_environment::var("FACTORY_STATE_SECRET")?;
        (!secret.is_empty()).then(|| Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
        })
    }
}
impl TenantStateSigner for StateSigner {
    fn sign(&self, org_id: &str, user_id: &str, factory_project_id: Option<&str>) -> String {
        let payload = json!({"orgId":org_id,"userId":user_id,"factoryProjectId":factory_project_id,"nonce":Uuid::new_v4().to_string()});
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
        let sig = hmac::sign(&self.key, encoded.as_bytes());
        format!(
            "{encoded}.{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sig.as_ref())
        )
    }
    fn verify(&self, state: Option<&str>) -> Option<VerifiedState> {
        let (payload, sig) = state?.split_once('.')?;
        let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(sig)
            .ok()?;
        hmac::verify(&self.key, payload.as_bytes(), &sig).ok()?;
        let value: Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload)
                .ok()?,
        )
        .ok()?;
        Some(VerifiedState {
            user_id: value.get("userId")?.as_str()?.to_owned(),
            org_id: value
                .get("orgId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            nonce: value.get("nonce")?.as_str()?.to_owned(),
            factory_project_id: value
                .get("factoryProjectId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}
struct SlackTokens;
impl TokenEndpoint for SlackTokens {
    fn post_form(
        &self,
        url: &str,
        form: &[(&str, &str)],
        timeout_ms: u64,
    ) -> Result<TokenHttpResponse, StoreError> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                let response = rig_reqwest::reqwest::Client::builder()
                    .timeout(Duration::from_millis(timeout_ms))
                    // The form holds the client secret; never send it on.
                    .redirect(rig_reqwest::reqwest::redirect::Policy::none())
                    .build()
                    .map_err(store_error)?
                    .post(url)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(
                        form_urlencoded::Serializer::new(String::new())
                            .extend_pairs(form)
                            .finish(),
                    )
                    .send()
                    .await
                    .map_err(store_error)?;
                let ok = response.status().is_success();
                let json = response.json::<Value>().await.ok();
                Ok(TokenHttpResponse { ok, json })
            })
        })
    }

    fn get_json(&self, url: &str, timeout_ms: u64) -> Result<Option<Value>, StoreError> {
        if url != "https://slack.com/openid/connect/keys" {
            return Ok(None);
        }
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                let response = rig_reqwest::reqwest::Client::builder()
                    .timeout(Duration::from_millis(timeout_ms))
                    .build()
                    .map_err(store_error)?
                    .get(url)
                    .send()
                    .await
                    .map_err(store_error)?;
                if !response.status().is_success() {
                    return Ok(None);
                }
                Ok(response.json::<Value>().await.ok())
            })
        })
    }
}
struct PgAccounts {
    pool: PgPool,
}
impl AccountLinkStore for PgAccounts {
    fn save_account_link(&self, link: &SaveAccountLink) -> Result<AccountLink, StoreError> {
        let result=tokio::task::block_in_place(||tokio::runtime::Handle::current().block_on(async{sqlx::query("INSERT INTO channel_account_links (id,platform,external_team_id,external_user_id,org_id,user_id,external_team_name,external_user_name,default_factory_project_id,linked_at) VALUES ($1::text::uuid,$2,$3,$4,$5,$6,$7,$8,NULL,now()) ON CONFLICT (platform,external_team_id,external_user_id) DO UPDATE SET external_team_name=EXCLUDED.external_team_name,external_user_name=EXCLUDED.external_user_name,linked_at=now() WHERE channel_account_links.org_id=EXCLUDED.org_id AND channel_account_links.user_id=EXCLUDED.user_id RETURNING platform,external_team_id,external_user_id,external_team_name,external_user_name,default_factory_project_id,linked_at").bind(Uuid::new_v4().to_string()).bind(&link.platform).bind(&link.external_team_id).bind(&link.external_user_id).bind(&link.org_id).bind(&link.user_id).bind(&link.external_team_name).bind(&link.external_user_name).fetch_one(&self.pool).await})).map_err(store_error)?;
        row_account(&result)
    }
    fn set_default_factory(&self, u: &SetDefaultFactory) -> Result<bool, StoreError> {
        let project = u.factory_project_id.as_str().map(str::to_owned);
        let platform = string(&u.platform)?;
        let team = string(&u.external_team_id)?;
        let user = string(&u.external_user_id)?;
        tokio::task::block_in_place(||tokio::runtime::Handle::current().block_on(async{sqlx::query("UPDATE channel_account_links SET default_factory_project_id=$1 WHERE org_id='local' AND user_id=$2 AND platform=$3 AND external_team_id=$4 AND external_user_id=$5").bind(project).bind(&u.user_id).bind(platform).bind(team).bind(user).execute(&self.pool).await})).map(|r|r.rows_affected()>0).map_err(store_error)
    }
    fn list_account_links_for_user(&self, user: &str) -> Result<Vec<AccountLink>, StoreError> {
        tokio::task::block_in_place(||tokio::runtime::Handle::current().block_on(async{sqlx::query("SELECT platform,external_team_id,external_user_id,external_team_name,external_user_name,default_factory_project_id,linked_at FROM channel_account_links WHERE org_id='local' AND user_id=$1 ORDER BY linked_at DESC,id").bind(user).fetch_all(&self.pool).await})).map_err(store_error)?.iter().map(row_account).collect()
    }
    fn delete_account_link_for_user(&self, u: &DeleteAccountLink) -> Result<bool, StoreError> {
        let platform = string(&u.platform)?;
        let team = string(&u.external_team_id)?;
        let user = string(&u.external_user_id)?;
        tokio::task::block_in_place(||tokio::runtime::Handle::current().block_on(async{sqlx::query("DELETE FROM channel_account_links WHERE org_id='local' AND user_id=$1 AND platform=$2 AND external_team_id=$3 AND external_user_id=$4").bind(&u.user_id).bind(platform).bind(team).bind(user).execute(&self.pool).await})).map(|r|r.rows_affected()>0).map_err(store_error)
    }
}
struct PgProjects {
    pool: PgPool,
}
impl ProjectDirectory for PgProjects {
    fn get(&self, org: &str, id: &Value) -> Result<bool, StoreError> {
        let Some(id) = id.as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
            return Ok(false);
        };
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM factory_projects WHERE org_id=$1 AND id=$2::text::uuid)",
                )
                .bind(org)
                .bind(id.to_string())
                .fetch_one(&self.pool)
                .await
            })
        })
        .map_err(store_error)
    }
    fn list_ids(&self, org: &str) -> Result<Vec<String>, StoreError> {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                sqlx::query_scalar::<_, String>(
                    "SELECT id::text FROM factory_projects WHERE org_id=$1 ORDER BY created_at,id",
                )
                .bind(org)
                .fetch_all(&self.pool)
                .await
            })
        })
        .map_err(store_error)
    }
}
fn string(value: &Value) -> Result<&str, StoreError> {
    value
        .as_str()
        .ok_or_else(|| StoreError("invalid field".into()))
}
fn row_account(row: &sqlx::postgres::PgRow) -> Result<AccountLink, StoreError> {
    use sqlx::Row as _;
    Ok(AccountLink {
        platform: row.try_get("platform").map_err(store_error)?,
        external_team_id: row.try_get("external_team_id").map_err(store_error)?,
        external_user_id: row.try_get("external_user_id").map_err(store_error)?,
        external_team_name: row.try_get("external_team_name").map_err(store_error)?,
        external_user_name: row.try_get("external_user_name").map_err(store_error)?,
        default_factory_project_id: row
            .try_get("default_factory_project_id")
            .map_err(store_error)?,
        linked_at: row
            .try_get::<chrono::DateTime<chrono::Utc>, _>("linked_at")
            .map_err(store_error)?
            .to_rfc3339(),
    })
}
fn store_error(error: impl std::fmt::Display) -> StoreError {
    StoreError(error.to_string())
}

#[cfg(test)]
mod slack_token_redirect_tests {
    use super::*;
    use axum::http::{StatusCode, header::LOCATION};
    use std::sync::{Arc, Mutex};

    #[tokio::test(flavor = "multi_thread")]
    async fn the_client_secret_is_not_sent_on_to_a_redirect_target() -> std::io::Result<()> {
        for status in [
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::PERMANENT_REDIRECT,
        ] {
            let bodies = Arc::new(Mutex::new(Vec::<(&str, String)>::new()));
            let (token, elsewhere) = (Arc::clone(&bodies), Arc::clone(&bodies));
            let app = axum::Router::new()
                .route(
                    "/token",
                    axum::routing::post(move |body: String| async move {
                        token.lock().unwrap().push(("token", body));
                        (status, [(LOCATION, "/elsewhere")])
                    }),
                )
                .route(
                    "/elsewhere",
                    axum::routing::post(move |body: String| async move {
                        elsewhere.lock().unwrap().push(("elsewhere", body));
                        r#"{"ok":true}"#
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("http://{}/token", listener.local_addr()?);
            let server = tokio::spawn(async move { axum::serve(listener, app).await });

            let response = SlackTokens
                .post_form(&url, &[("client_secret", "secret")], 5_000)
                .map_err(|error| std::io::Error::other(error.0))?;
            server.abort();

            assert!(!response.ok, "{status} must not count as a token");
            assert_eq!(
                *bodies.lock().unwrap(),
                [("token", "client_secret=secret".to_owned())],
                "{status}"
            );
        }
        Ok(())
    }
}
