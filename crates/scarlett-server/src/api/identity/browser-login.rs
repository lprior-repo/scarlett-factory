use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::{Extensions, HeaderMap, StatusCode, header, request::Parts};
use axum::response::Response;
use jiff::Timestamp;
use scarlett_runtime::flow::owner::concurrency::RateLimiter;
use serde_json::{Value, json};
use sqlx::PgPool;
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::{ProjectReads, native_json};
use crate::launch_environment::operator_var;
use crate::units::contract::{ApiPrincipal, CredentialKind, CredentialStore, IssueCredential, PrincipalKind};
use crate::units::contract::principal::{SESSION_COOKIE, hash_token};
use crate::units::run_api::access::SESSION_LIFETIME;

#[derive(Clone, Copy)]
pub(in crate::units) struct Policy {
    pub enabled: bool,
    pub signup: bool,
}

pub(super) fn policy(extensions: &Extensions) -> Policy {
    if let Some(policy) = extensions.get::<Policy>() {
        return *policy;
    }
    let signup = operator_var("SCARLETT_AUTH_ALLOW_SIGN_UP").as_deref() == Some("true");
    Policy {
        signup,
        enabled: signup || operator_var("SCARLETT_AUTH_CREDENTIALS").as_deref() == Some("true"),
    }
}

pub(super) fn pool(extensions: &Extensions) -> Option<&PgPool> {
    extensions.get::<ProjectReads>().map(|storage| &storage.pool)
        .or_else(|| extensions.get::<PgPool>())
}

pub(super) fn error(headers: &HeaderMap, status: StatusCode, message: &str) -> Response {
    native_json(status, json!({"error":message}), headers)
}

pub(super) fn unavailable(headers: &HeaderMap) -> Response {
    error(headers, StatusCode::SERVICE_UNAVAILABLE, "Identity service unavailable")
}

pub(super) fn allowed(key: &str) -> bool {
    static LIMIT: LazyLock<Mutex<Option<RateLimiter>>> = LazyLock::new(|| {
        Mutex::new(RateLimiter::new(10, 10, Duration::from_secs(60)).ok())
    });
    let Ok(mut limiter) = LIMIT.lock() else { return false };
    let bucket = hex::encode(hash_token(key));
    limiter.as_mut().is_some_and(|limiter| limiter.allow_bounded(bucket, Instant::now(), 65536))
}

pub(super) fn same_origin(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let valid = origins.next().is_some_and(|origin| crate::units::public_origin::trusted_origin(headers)
        .is_some_and(|trusted| origin.as_bytes() == trusted.as_bytes()));
    let mut sites = headers.get_all("sec-fetch-site").iter();
    valid && origins.next().is_none()
        && sites.next().is_some_and(|site| site == "same-origin" || site == "none")
        && sites.next().is_none()
}

pub(super) fn cookie(response: &mut Response, name: &str, value: &str, seconds: u64) -> Result<(), ()> {
    let encoded = format!("{name}={value}; Path=/; Max-Age={seconds}; Secure; HttpOnly; SameSite=Lax");
    let mut header = axum::http::HeaderValue::from_str(&encoded).map_err(|_| ())?;
    header.set_sensitive(true);
    response.headers_mut().append(header::SET_COOKIE, header);
    response.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    Ok(())
}

async fn issue(pool: &PgPool, org: &str, user: &str, projects: &[Uuid], default: Option<Uuid>, headers: &HeaderMap) -> Result<Response, ()> {
    let now = Timestamp::now();
    let lifetime = jiff::SignedDuration::try_from(SESSION_LIFETIME).map_err(|_| ())?;
    let expires_at = now.checked_add(lifetime).map_err(|_| ())?;
    let issued = CredentialStore::new(pool.clone()).issue(IssueCredential {
        kind: CredentialKind::Session,
        org_id: org, user_id: user, project_ids: projects,
        default_project_id: default, run_id: None,
        sandbox_inventory: false, run_tools: false, expires_at, now,
    }).await.map_err(|_| ())?;
    let mut response = native_json(StatusCode::OK, json!({"success":true,"user":{
        "id":user,"organizationId":org,"projectIds":projects
    }}), headers);
    cookie(&mut response, SESSION_COOKIE, &issued.token, SESSION_LIFETIME.as_secs())?;
    Ok(response)
}

pub(super) async fn session(request: Request, refresh: bool) -> Response {
    let headers = request.headers();
    let unauthorized = || error(headers, StatusCode::UNAUTHORIZED, "Session required");
    if !crate::units::contract::principal::has_explicit_credential(&request)
        && !policy(request.extensions()).enabled && super::sso::Provider::configured(request.extensions()).is_none()
    {
        let message = if refresh { "Session refresh not configured" } else { "Logout not configured" };
        return error(headers, StatusCode::NOT_FOUND, message);
    }
    if !same_origin(headers) { return unauthorized() }
    let Some(pool) = pool(request.extensions()) else { return unavailable(headers) };
    let now = Timestamp::now();
    let Ok(user) = ApiPrincipal::resolve(pool, &request, now).await else { return unauthorized() };
    let PrincipalKind::Session { credential_id } = *user.kind() else { return unauthorized() };
    let store = CredentialStore::new(pool.clone());
    if refresh {
        let Ok(token) = crate::units::contract::principal::generate_token() else { return unavailable(headers) };
        let Ok(lifetime) = jiff::SignedDuration::try_from(SESSION_LIFETIME) else { return unavailable(headers) };
        let Ok(expires_at) = now.checked_add(lifetime) else { return unavailable(headers) };
        let mut response = native_json(StatusCode::OK, json!({"success":true,"user":{
            "id":user.user_id(),"organizationId":user.org_id(),"projectIds":user.projects()
        }}), headers);
        if cookie(&mut response, SESSION_COOKIE, &token, SESSION_LIFETIME.as_secs()).is_err() { return unavailable(headers) }
        return match store.rotate_session(credential_id, user.org_id(), user.user_id(), &token, now, expires_at).await {
            Ok(true) => response,
            Ok(false) => unauthorized(),
            Err(_) => unavailable(headers),
        };
    }
    match store.revoke_session(credential_id, user.org_id(), user.user_id(), now).await {
        Err(_) => return unavailable(headers),
        Ok(false) => return unauthorized(),
        Ok(true) => {}
    }
    let mut response = native_json(StatusCode::OK, json!({"success":true}), headers);
    if cookie(&mut response, SESSION_COOKIE, "", 0).is_err() { return unavailable(headers) }
    response
}

pub(super) fn has_account(request: &Request) -> bool {
    request.extensions().get::<ApiPrincipal>().is_some_and(|user| {
        matches!(user.kind(), PrincipalKind::Session { .. } | PrincipalKind::Operator)
    })
}

pub(super) async fn permissions(request: Request) -> Response {
    let headers = request.headers();
    let denied = || error(headers, StatusCode::FORBIDDEN, "Admin access required");
    let Some(user) = request.extensions().get::<ApiPrincipal>() else { return denied() };
    if !matches!(user.kind(), PrincipalKind::Operator) { return denied() }
    let permissions = match request.uri().path().split('/').nth(4) {
        Some("admin") => &["*"][..],
        Some("viewer") => &["*:read"][..],
        _ => return super::scarlett_not_found(&request),
    };
    native_json(StatusCode::OK, json!({"permissions":permissions}), headers)
}

#[derive(sqlx::FromRow)]
pub(super) struct Account {
    id: Uuid,
    project_id: Uuid,
    digest: Option<Vec<u8>>,
}

pub(super) async fn lookup(pool: &PgPool, issuer: &str, subject: &str) -> Result<Option<Account>, sqlx::Error> {
    if !sqlx::query_scalar::<_, bool>("SELECT to_regclass('scarlett_login_accounts') IS NOT NULL")
        .fetch_one(pool).await? {
        create_accounts(pool).await?;
    }
    sqlx::query_as("SELECT id, project_id, digest FROM scarlett_login_accounts
        WHERE issuer=$1 AND subject=$2").bind(issuer).bind(subject).fetch_optional(pool).await
}

async fn create_accounts(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('scarlett_login_accounts', 0))")
        .execute(&mut *tx).await?;
    sqlx::query("CREATE TABLE IF NOT EXISTS scarlett_login_accounts (
        id uuid PRIMARY KEY, issuer text NOT NULL, subject text NOT NULL,
        project_id uuid NOT NULL, digest bytea, UNIQUE(issuer,subject))")
        .execute(&mut *tx).await?;
    tx.commit().await
}

pub(super) async fn register(pool: &PgPool, issuer: &str, subject: &str, id: Uuid, digest: Option<&[u8]>)
    -> Result<Option<Account>, sqlx::Error>
{
    let mut tx = pool.begin().await?;
    let project_id = Uuid::new_v4();
    let inserted = sqlx::query("INSERT INTO scarlett_login_accounts(id,issuer,subject,project_id,digest)
        VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
        .bind(id).bind(issuer).bind(subject).bind(project_id).bind(digest).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 { return Ok(None) }
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at)
        VALUES ($1,$2,$2,'Personal project',now(),now())")
        .bind(project_id).bind(id.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some(Account { id, project_id, digest: None }))
}

pub(super) async fn signed_in(pool: &PgPool, account: Account, headers: &HeaderMap) -> Response {
    let id = account.id.to_string();
    let owned = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM projects
        WHERE id=$1 AND org_id=$2 AND created_by=$2)")
        .bind(account.project_id).bind(&id).fetch_one(pool).await;
    match owned {
        Ok(true) => {}
        Ok(false) => return error(headers, StatusCode::FORBIDDEN, "Project access required"),
        Err(_) => return unavailable(headers),
    }
    issue(pool, &id, &id, &[account.project_id], Some(account.project_id), headers)
        .await.unwrap_or_else(|_| unavailable(headers))
}

async fn password_digest(password: String, id: Uuid) -> Result<[u8; 32], ()> {
    static HASH_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let permit = HASH_SLOTS.try_acquire().map_err(|_| ())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut digest = [0; 32];
        argon2::Argon2::default().hash_password_into(password.as_bytes(), id.as_bytes(), &mut digest)
            .map_err(|_| ())?;
        Ok(digest)
    }).await.map_err(|_| ())?
}

pub(super) fn password_matches(expected: Option<&[u8]>, digest: &[u8; 32]) -> bool {
    let comparison = match expected { Some(value) => value, None => &[0; 32] };
    bool::from(comparison.ct_eq(digest)) && expected.is_some()
}

pub(super) async fn credentials(parts: Parts, value: Option<Value>, signup: bool) -> Response {
    let headers = &parts.headers;
    let policy = policy(&parts.extensions);
    if !policy.enabled {
        return error(headers, StatusCode::NOT_FOUND, "Credentials authentication not configured");
    }
    if !same_origin(headers) || (signup && !policy.signup) {
        return error(headers, StatusCode::FORBIDDEN, "Sign-in policy denied this request");
    }
    let Some(pool) = pool(&parts.extensions) else { return unavailable(headers) };
    let Some(mut value) = value else { return error(headers, StatusCode::BAD_REQUEST, "Missing credentials") };
    let (Value::String(email), Value::String(password)) = (value["email"].take(), value["password"].take())
        else { return error(headers, StatusCode::BAD_REQUEST, "Invalid credentials") };
    if email.len() > 254 || password.len() > 1024 || (signup && password.chars().count() < 12) {
        return error(headers, StatusCode::BAD_REQUEST, "Invalid email or password length");
    }
    let email = email.to_ascii_lowercase();
    if !allowed(&email) { return error(headers, StatusCode::TOO_MANY_REQUESTS, "Too many login attempts") }
    let Ok(account) = lookup(pool, "password", &email).await else { return unavailable(headers) };
    let id = match account.as_ref() {
        Some(user) => user.id,
        None if signup => Uuid::new_v4(),
        None => Uuid::nil(),
    };
    let Ok(digest) = password_digest(password, id).await else { return unavailable(headers) };
    let rejected = || error(headers, StatusCode::UNAUTHORIZED, "Invalid email or password");
    if signup {
        return match register(pool, "password", &email, id, Some(&digest)).await {
            Ok(Some(account)) => signed_in(pool, account, headers).await,
            Ok(None) => rejected(),
            Err(_) => unavailable(headers),
        };
    }
    let expected = account.as_ref().and_then(|user| user.digest.as_deref());
    if !password_matches(expected, &digest) { return rejected() }
    match account {
        Some(account) => signed_in(pool, account, headers).await,
        None => rejected(),
    }
}
