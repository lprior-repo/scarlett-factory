use axum::extract::Request;
use axum::http::Method;
use axum::http::header::{AUTHORIZATION, COOKIE};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::Timestamp;
use ring::rand::{SecureRandom, SystemRandom};
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueFormat, PgValueRef};
use sqlx::{Decode, Encode, FromRow, PgPool, Postgres, Type};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::error::ApiError;

pub const SESSION_COOKIE: &str = "scarlett_session";

struct ResolveInput {
    bearer: Option<String>,
    session: Option<String>,
    malformed_credential: bool,
    local: bool,
}

impl ResolveInput {
    fn extract(request: &Request) -> Self {
        let view = crate::request_view::RequestView::from(request);
        let local_operator = crate::connection_metadata::local_operator(view);
        let local_flow = super::super::factory_request_gate::local_request(view);
        let bearer = bearer_token(request).map(str::to_owned);
        let session = session_token(request).map(str::to_owned);
        let malformed_credential = (request.headers().contains_key(AUTHORIZATION)
            && bearer.is_none())
            || (session_cookie_present(request) && session.is_none());
        Self {
            bearer,
            session,
            malformed_credential,
            local: local_operator && local_flow && !malformed_credential,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrincipalKind {
    Local,
    Session { credential_id: Uuid },
    Token { credential_id: Uuid },
    Worker { credential_id: Uuid, run_id: Uuid },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiPrincipal {
    org_id: String,
    user_id: String,
    projects: Vec<Uuid>,
    default_project_id: Option<Uuid>,
    kind: PrincipalKind,
    sandbox_inventory: bool,
    run_tools: bool,
}

impl ApiPrincipal {
    pub fn new(
        org_id: impl Into<String>,
        user_id: impl Into<String>,
        projects: Vec<Uuid>,
        default_project_id: Option<Uuid>,
        kind: PrincipalKind,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            user_id: user_id.into(),
            projects,
            default_project_id,
            kind,
            sandbox_inventory: false,
            run_tools: false,
        }
    }

    pub fn local(projects: Vec<Uuid>, default_project_id: Option<Uuid>) -> Self {
        Self::new(
            "local",
            "local",
            projects,
            default_project_id,
            PrincipalKind::Local,
        )
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn projects(&self) -> &[Uuid] {
        &self.projects
    }

    pub fn default_project_id(&self) -> Option<Uuid> {
        self.default_project_id
    }

    pub fn kind(&self) -> &PrincipalKind {
        &self.kind
    }

    pub fn allows_project(&self, project_id: Uuid) -> bool {
        self.projects.contains(&project_id)
    }

    pub fn require_user(&self) -> Result<(), ApiError> {
        match self.kind {
            PrincipalKind::Local | PrincipalKind::Session { .. } | PrincipalKind::Token { .. } => {
                Ok(())
            }
            PrincipalKind::Worker { .. } => Err(ApiError::forbidden()),
        }
    }

    pub fn run_tools(&self) -> bool {
        self.run_tools
    }

    pub fn require_sandbox_inventory(&self) -> Result<(), ApiError> {
        match self.kind {
            PrincipalKind::Local | PrincipalKind::Session { .. } | PrincipalKind::Token { .. } => {
                Ok(())
            }
            PrincipalKind::Worker { .. } if self.sandbox_inventory => Ok(()),
            PrincipalKind::Worker { .. } => Err(ApiError::forbidden()),
        }
    }

    pub fn require_worker_run(&self, run_id: Uuid) -> Result<(), ApiError> {
        match self.kind {
            PrincipalKind::Worker { run_id: actual, .. } if actual == run_id => Ok(()),
            PrincipalKind::Worker { .. } => Err(ApiError::forbidden()),
            _ => Err(ApiError::forbidden()),
        }
    }

    pub fn confine_worker_dispatch(&self, method: &Method, path: &str) -> Result<(), ApiError> {
        let PrincipalKind::Worker { run_id, .. } = self.kind else {
            return Ok(());
        };
        if path_ends_with(path, &["approve", "deny", "pause", "unpause", "timeline"]) {
            return Err(ApiError::forbidden());
        }
        if let Some(valid) = sandbox_inventory_path(path) {
            return if valid && method == Method::GET && self.sandbox_inventory {
                Ok(())
            } else {
                Err(ApiError::forbidden())
            };
        }
        if run_sandbox_operation(path) {
            return Err(ApiError::forbidden());
        }
        if self.run_tools && run_management_path(method, path) {
            return Ok(());
        }
        if run_id_in_path(path) == Some(run_id) {
            return Ok(());
        }
        Err(ApiError::forbidden())
    }

    pub async fn local_for_request(pool: &PgPool) -> Result<Self, ApiError> {
        let projects = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM factory_projects WHERE org_id = 'local' ORDER BY updated_at DESC, id",
        )
        .fetch_all(pool)
        .await
        .map_err(|_| {
            ApiError::new(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Project lookup failed",
            )
        })?;
        Ok(Self::local(projects, None))
    }

    pub fn resolve<'a>(
        pool: &'a PgPool,
        request: &Request,
        now: Timestamp,
    ) -> impl std::future::Future<Output = Result<Self, ApiError>> + Send + 'a {
        Self::resolve_input(pool, ResolveInput::extract(request), now)
    }

    async fn resolve_input(
        pool: &PgPool,
        input: ResolveInput,
        now: Timestamp,
    ) -> Result<Self, ApiError> {
        if input.malformed_credential {
            return Err(ApiError::unauthorized_with_code("access_token_invalid"));
        }
        let credentials = CredentialStore::new(pool.clone());
        if let Some(token) = input.bearer {
            return credentials.authenticate(&token, now).await;
        }
        if let Some(token) = input.session {
            return credentials.authenticate_session(&token, now).await;
        }
        if input.local {
            return Self::local_for_request(pool).await;
        }
        Err(ApiError::unauthorized())
    }
}

#[derive(Clone, Debug)]
pub struct CredentialStore {
    pool: PgPool,
}

#[derive(Clone, Debug)]
pub struct NewCredential<'a> {
    pub id: Uuid,
    pub token: &'a str,
    pub kind: CredentialKind,
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub project_ids: &'a [Uuid],
    pub default_project_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub sandbox_inventory: bool,
    pub run_tools: bool,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialKind {
    Session,
    Token,
    Worker,
}

impl CredentialKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Token => "token",
            Self::Worker => "worker",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "session" => Some(Self::Session),
            "token" => Some(Self::Token),
            "worker" => Some(Self::Worker),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CredentialRecord {
    pub id: Uuid,
    pub kind: String,
    pub org_id: String,
    pub user_id: String,
    pub project_ids: Vec<Uuid>,
    pub default_project_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub sandbox_inventory: bool,
    pub run_tools: bool,
    pub expires_at: Timestamp,
    pub revoked_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

#[derive(FromRow)]
struct PgCredentialRecord {
    id: Uuid,
    kind: String,
    org_id: String,
    user_id: String,
    project_ids: Vec<Uuid>,
    default_project_id: Option<Uuid>,
    run_id: Option<Uuid>,
    sandbox_inventory: bool,
    run_tools: bool,
    expires_at: PgTimestamp,
    revoked_at: Option<PgTimestamp>,
    created_at: PgTimestamp,
}

impl From<PgCredentialRecord> for CredentialRecord {
    fn from(record: PgCredentialRecord) -> Self {
        Self {
            id: record.id,
            kind: record.kind,
            org_id: record.org_id,
            user_id: record.user_id,
            project_ids: record.project_ids,
            default_project_id: record.default_project_id,
            run_id: record.run_id,
            sandbox_inventory: record.sandbox_inventory,
            run_tools: record.run_tools,
            expires_at: record.expires_at.0,
            revoked_at: record.revoked_at.map(|timestamp| timestamp.0),
            created_at: record.created_at.0,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("credential store failed")]
    Store(#[from] sqlx::Error),
    #[error("invalid credential")]
    Invalid,
    #[error("credential expired")]
    Expired,
    #[error("credential revoked")]
    Revoked,
}

impl CredentialStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert(&self, credential: NewCredential<'_>) -> Result<(), CredentialError> {
        if credential.project_ids.is_empty()
            || credential
                .default_project_id
                .is_some_and(|id| !credential.project_ids.contains(&id))
            || credential.kind == CredentialKind::Worker && credential.run_id.is_none()
            || credential.kind != CredentialKind::Worker && credential.run_id.is_some()
            || credential.kind != CredentialKind::Worker
                && (credential.sandbox_inventory || credential.run_tools)
        {
            return Err(CredentialError::Invalid);
        }
        sqlx::query(
            "INSERT INTO scarlett_api_credentials \
             (id, token_hash, kind, org_id, user_id, project_ids, default_project_id, run_id, sandbox_inventory, run_tools, expires_at, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(credential.id)
        .bind(hash_token(credential.token).as_slice())
        .bind(credential.kind.as_str())
        .bind(credential.org_id)
        .bind(credential.user_id)
        .bind(credential.project_ids)
        .bind(credential.default_project_id)
        .bind(credential.run_id)
        .bind(credential.sandbox_inventory)
        .bind(credential.run_tools)
        .bind(PgTimestamp(credential.expires_at))
        .bind(PgTimestamp(credential.created_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn authenticate(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<ApiPrincipal, ApiError> {
        let record = self.lookup(token).await?;
        self.principal(record, now, false)
    }

    pub async fn authenticate_session(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<ApiPrincipal, ApiError> {
        let record = self.lookup(token).await?;
        self.principal(record, now, true)
    }

    pub async fn list_sessions(
        &self,
        org_id: &str,
        user_id: &str,
    ) -> Result<Vec<CredentialRecord>, CredentialError> {
        let rows = sqlx::query_as::<_, PgCredentialRecord>(
            "SELECT id, kind, org_id, user_id, project_ids, default_project_id, run_id, sandbox_inventory, run_tools, expires_at, revoked_at, created_at \
             FROM scarlett_api_credentials WHERE org_id = $1 AND user_id = $2 AND kind = 'session' \
             ORDER BY created_at DESC, id",
        )
        .bind(org_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(CredentialRecord::from).collect())
    }

    pub async fn revoke_session(
        &self,
        credential_id: Uuid,
        org_id: &str,
        user_id: &str,
        now: Timestamp,
    ) -> Result<bool, CredentialError> {
        let result = sqlx::query(
            "UPDATE scarlett_api_credentials SET revoked_at = $4 \
             WHERE id = $1 AND org_id = $2 AND user_id = $3 AND kind = 'session' AND revoked_at IS NULL",
        )
        .bind(credential_id)
        .bind(org_id)
        .bind(user_id)
        .bind(PgTimestamp(now))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn lookup(&self, token: &str) -> Result<CredentialRecord, ApiError> {
        sqlx::query_as::<_, PgCredentialRecord>(
            "SELECT id, kind, org_id, user_id, project_ids, default_project_id, run_id, sandbox_inventory, run_tools, expires_at, revoked_at, created_at \
             FROM scarlett_api_credentials WHERE token_hash = $1",
        )
        .bind(hash_token(token).as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "Credential lookup failed"))?
        .map(CredentialRecord::from)
        .ok_or_else(|| ApiError::unauthorized_with_code("access_token_invalid"))
    }

    fn principal(
        &self,
        record: CredentialRecord,
        now: Timestamp,
        session_only: bool,
    ) -> Result<ApiPrincipal, ApiError> {
        if record.revoked_at.is_some() {
            return Err(ApiError::unauthorized_with_code("access_token_invalid"));
        }
        if record.expires_at <= now {
            return Err(ApiError::unauthorized_with_code("access_token_expired"));
        }
        let kind = CredentialKind::from_str(&record.kind)
            .ok_or_else(|| ApiError::unauthorized_with_code("access_token_invalid"))?;
        if (session_only && kind != CredentialKind::Session)
            || (!session_only && kind == CredentialKind::Session)
        {
            return Err(ApiError::unauthorized_with_code("access_token_invalid"));
        }
        let principal_kind = match kind {
            CredentialKind::Session => PrincipalKind::Session {
                credential_id: record.id,
            },
            CredentialKind::Token => PrincipalKind::Token {
                credential_id: record.id,
            },
            CredentialKind::Worker => PrincipalKind::Worker {
                credential_id: record.id,
                run_id: record
                    .run_id
                    .ok_or_else(|| ApiError::unauthorized_with_code("access_token_invalid"))?,
            },
        };
        let mut principal = ApiPrincipal::new(
            record.org_id,
            record.user_id,
            record.project_ids,
            record.default_project_id,
            principal_kind,
        );
        principal.sandbox_inventory = record.sandbox_inventory;
        principal.run_tools = record.run_tools;
        Ok(principal)
    }
}

#[derive(Clone, Copy, Debug)]
struct PgTimestamp(Timestamp);

impl Type<Postgres> for PgTimestamp {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("timestamptz")
    }
}

impl Encode<'_, Postgres> for PgTimestamp {
    fn encode_by_ref(
        &self,
        buf: &mut PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        let micros = self
            .0
            .as_microsecond()
            .checked_sub(946_684_800_000_000)
            .ok_or("timestamp out of PostgreSQL range")?;
        i64::encode(micros, buf)
    }

    fn size_hint(&self) -> usize {
        size_of::<i64>()
    }
}

impl<'r> Decode<'r, Postgres> for PgTimestamp {
    fn decode(value: PgValueRef<'r>) -> Result<Self, sqlx::error::BoxDynError> {
        let micros = match value.format() {
            PgValueFormat::Binary => i64::decode(value)?,
            PgValueFormat::Text => {
                let text = value.as_str()?;
                let timestamp = text.parse::<Timestamp>()?;
                timestamp
                    .as_microsecond()
                    .checked_sub(946_684_800_000_000)
                    .ok_or("timestamp out of PostgreSQL range")?
            }
        };
        let unix_micros = micros
            .checked_add(946_684_800_000_000)
            .ok_or("timestamp out of range")?;
        Ok(Self(Timestamp::from_microsecond(unix_micros)?))
    }
}

pub fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub fn tokens_equal(left: &str, right: &str) -> bool {
    bool::from(hash_token(left).ct_eq(&hash_token(right)))
}

pub fn generate_token() -> Result<String, ApiError> {
    let mut bytes = [0_u8; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "Credential generation failed",
        )
    })?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn run_management_path(method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/v1/runs") else {
        return false;
    };
    match rest {
        "" => method == Method::GET,
        "/resolve" => method == Method::GET,
        "/archive" | "/unarchive" | "/delete" => method == Method::POST,
        _ => {
            let mut segments = rest.split('/');
            if segments.next() != Some("") {
                return false;
            }
            let Some(id) = segments.next().filter(|id| !id.is_empty()) else {
                return false;
            };
            if parse_run_id(id).is_none() {
                return false;
            }
            match (segments.next(), segments.next(), segments.next()) {
                (None, None, None) => method == Method::GET,
                (Some("parent"), None, None) => {
                    matches!(method, Method::PUT | Method::DELETE)
                }
                (Some("archive" | "unarchive"), None, None) => method == Method::POST,
                _ => false,
            }
        }
    }
}

fn run_sandbox_operation(path: &str) -> bool {
    if !path.starts_with("/api/v1/runs/") {
        return false;
    }
    let segments = path
        .split('/')
        .map(|segment| crate::factory_spa::percent_decode(segment))
        .collect::<Option<Vec<_>>>();
    let Some(segments) = segments else {
        return path.starts_with("/api/v1/runs/");
    };
    let segments = segments
        .iter()
        .map(std::borrow::Cow::as_ref)
        .collect::<Vec<_>>();
    if segments.len() < 5 || segments[..4] != ["", "api", "v1", "runs"] {
        return false;
    }
    let operation = segments.get(5..).map(<[_]>::as_ref);
    let sandbox = matches!(
        operation,
        Some(["preview"] | ["ssh"] | ["sandbox"])
            | Some(["sandbox", "services" | "files" | "file" | "vnc"])
    );
    sandbox
}

fn sandbox_inventory_path(path: &str) -> Option<bool> {
    let mut segments = path.split('/');
    if segments.next() != Some("")
        || segments.next() != Some("api")
        || segments.next() != Some("v1")
        || segments.next() != Some("sandboxes")
    {
        return None;
    }
    Some(match (segments.next(), segments.next()) {
        (None, None) => true,
        (Some(id), None) => {
            !id.is_empty()
                && crate::factory_spa::percent_decode(id)
                    .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        }
        _ => false,
    })
}

fn path_ends_with(path: &str, suffixes: &[&str]) -> bool {
    let Some(last) = path.split('/').next_back() else {
        return false;
    };
    let last = crate::factory_spa::percent_decode(last).unwrap_or(std::borrow::Cow::Borrowed(last));
    suffixes.contains(&last.as_ref())
}

fn run_id_in_path(path: &str) -> Option<Uuid> {
    let mut segments = path.split('/').peekable();
    let mut found = None;
    while let Some(segment) = segments.next() {
        let segment = crate::factory_spa::percent_decode(segment)
            .unwrap_or(std::borrow::Cow::Borrowed(segment));
        let run_id = if matches!(segment.as_ref(), "runs" | "run") {
            let value = segments.next()?;
            let value = crate::factory_spa::percent_decode(value)
                .unwrap_or(std::borrow::Cow::Borrowed(value));
            parse_run_id(&value)
        } else if segment == "logs" && found.is_none() && path.starts_with("/api/logs/") {
            let value = segments.next()?;
            let value = crate::factory_spa::percent_decode(value)
                .unwrap_or(std::borrow::Cow::Borrowed(value));
            parse_run_id(&value)
        } else {
            continue;
        }?;
        if found.is_some_and(|existing| existing != run_id) {
            return None;
        }
        found = Some(run_id);
    }
    found
}

fn parse_run_id(value: &str) -> Option<Uuid> {
    if let Ok(run_id) = Uuid::parse_str(value) {
        return Some(run_id);
    }
    if value.len() != 26 {
        return None;
    }
    if value.as_bytes()[0] > b'7' {
        return None;
    }
    let mut decoded = 0_u128;
    for byte in value.bytes() {
        let upper = byte.to_ascii_uppercase();
        let digit = match upper {
            b'0'..=b'9' => upper - b'0',
            b'A'..=b'H' => upper - b'A' + 10,
            b'J' | b'K' => upper - b'A' + 9,
            b'M' | b'N' => upper - b'A' + 8,
            b'P'..=b'T' => upper - b'A' + 7,
            b'V'..=b'Z' => upper - b'A' + 6,
            _ => return None,
        };
        decoded = decoded.checked_mul(32)?.checked_add(u128::from(digit))?;
    }
    Some(Uuid::from_u128(decoded))
}

fn bearer_token(request: &Request) -> Option<&str> {
    let value = request.headers().get(AUTHORIZATION)?.to_str().ok()?;
    value
        .strip_prefix("Bearer ")
        .filter(|token| !token.is_empty())
}

pub(crate) fn has_explicit_credential(request: &Request) -> bool {
    request.headers().contains_key(AUTHORIZATION) || session_cookie_present(request)
}

fn session_cookie_present(request: &Request) -> bool {
    request
        .headers()
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, _)| name == SESSION_COOKIE)
}

fn session_token(request: &Request) -> Option<&str> {
    request
        .headers()
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(name, value)| (name == SESSION_COOKIE && !value.is_empty()).then_some(value))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;

    use super::*;

    fn request(headers: &[(&str, &str)], host: &str, origin: Option<&str>) -> Request {
        let mut builder = Request::builder().uri("/api/v1/user").header("host", host);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder
            .body(Body::empty())
            .unwrap_or_else(|error| panic!("request: {error}"))
    }

    #[test]
    fn bearer_and_session_tokens_are_parsed_without_retaining_them() {
        let authorization = format!("Bearer {}", "test-token");
        let bearer = request(&[("authorization", &authorization)], "localhost", None);
        assert_eq!(bearer_token(&bearer), Some("test-token"));
        let session = request(
            &[("cookie", "other=x; scarlett_session=session-token")],
            "localhost",
            None,
        );
        assert_eq!(session_token(&session), Some("session-token"));
        assert_eq!(hash_token("test-token").len(), 32);
        assert!(tokens_equal("test-token", "test-token"));
        assert!(!tokens_equal("test-token", "other-token"));
    }

    #[test]
    fn malformed_or_wrong_kind_credentials_are_not_local_fallbacks() {
        for authorization in ["Basic abc", "Bearer", "Bearer ", "bearer token"] {
            let request = request(
                &[("authorization", authorization)],
                "localhost:4111",
                Some("http://localhost:4111"),
            );
            assert!(bearer_token(&request).is_none(), "{authorization}");
            assert!(ResolveInput::extract(&request).malformed_credential);
        }
        let unrelated_cookie = request(
            &[("cookie", "theme=dark")],
            "localhost:4111",
            Some("http://localhost:4111"),
        );
        assert!(!has_explicit_credential(&unrelated_cookie));
        assert!(!ResolveInput::extract(&unrelated_cookie).malformed_credential);
        let empty_session = request(
            &[("cookie", "scarlett_session=")],
            "localhost:4111",
            Some("http://localhost:4111"),
        );
        assert!(ResolveInput::extract(&empty_session).malformed_credential);
        let mut remote = request(&[], "localhost:4111", Some("http://localhost:4111"));
        remote
            .extensions_mut()
            .insert(crate::connection_metadata::ConnectionMetadata::new(
                std::net::SocketAddr::new(std::net::IpAddr::from([192, 0, 2, 1]), 12345),
                std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), 4111),
            ));
        assert!(!ResolveInput::extract(&remote).local);
    }

    #[test]
    fn worker_token_is_refused_for_another_run() {
        let run_a = Uuid::new_v4();
        let principal = ApiPrincipal::new(
            "org",
            "worker",
            vec![Uuid::new_v4()],
            None,
            PrincipalKind::Worker {
                credential_id: Uuid::nil(),
                run_id: run_a,
            },
        );
        assert!(principal.require_worker_run(run_a).is_ok());
        assert_eq!(
            principal
                .require_worker_run(Uuid::new_v4())
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn worker_dispatch_requires_one_matching_run_and_decodes_route_segments() {
        let run_a = Uuid::new_v4();
        let run_b = Uuid::new_v4();
        let principal = ApiPrincipal::new(
            "org",
            "worker",
            vec![Uuid::new_v4()],
            None,
            PrincipalKind::Worker {
                credential_id: Uuid::nil(),
                run_id: run_a,
            },
        );
        assert!(
            principal
                .confine_worker_dispatch(&Method::GET, &format!("/api/v1/runs/{run_a}"))
                .is_ok()
        );
        assert!(
            principal
                .confine_worker_dispatch(&Method::GET, &format!("/api/logs/{run_a}"))
                .is_ok()
        );
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, &format!("/api/v1/runs/{run_b}"))
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN
        );
        for path in [
            "/api/v1/runs".to_owned(),
            format!("/api/v1/runs/not-a-run"),
            format!("/api/v1/runs/{run_a}/runs/{run_b}"),
        ] {
            assert_eq!(
                principal
                    .confine_worker_dispatch(&Method::GET, &path)
                    .unwrap_err()
                    .status(),
                axum::http::StatusCode::FORBIDDEN
            );
        }
        for operation in ["approve", "deny", "pause", "unpause", "timeline"] {
            let encoded = format!("%{:02X}{}", operation.as_bytes()[0], &operation[1..]);
            for suffix in [operation.to_owned(), encoded] {
                assert_eq!(
                    principal
                        .confine_worker_dispatch(
                            &Method::GET,
                            &format!("/api/v1/runs/{run_a}/{suffix}")
                        )
                        .unwrap_err()
                        .status(),
                    axum::http::StatusCode::FORBIDDEN
                );
            }
        }
    }

    #[test]
    fn run_tools_worker_is_limited_to_management_operations() {
        let run_id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut principal = ApiPrincipal::new(
            "org",
            "worker",
            vec![Uuid::new_v4()],
            None,
            PrincipalKind::Worker {
                credential_id: Uuid::nil(),
                run_id,
            },
        );
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, "/api/v1/runs")
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN
        );
        principal.run_tools = true;
        for (method, path) in [
            (Method::GET, "/api/v1/runs".to_owned()),
            (Method::GET, "/api/v1/runs/resolve?selector=flow".to_owned()),
            (Method::GET, format!("/api/v1/runs/{other}")),
            (Method::PUT, format!("/api/v1/runs/{other}/parent")),
            (Method::DELETE, format!("/api/v1/runs/{other}/parent")),
            (Method::POST, format!("/api/v1/runs/{other}/archive")),
            (Method::POST, format!("/api/v1/runs/{other}/unarchive")),
        ] {
            let path = path.split('?').next().unwrap_or(&path);
            assert!(
                principal.confine_worker_dispatch(&method, path).is_ok(),
                "{method} {path}"
            );
        }
        for (method, path) in [
            (Method::PATCH, format!("/api/v1/runs/{other}")),
            (Method::DELETE, format!("/api/v1/runs/{other}")),
            (Method::GET, format!("/api/v1/runs/{other}/settings")),
            (Method::POST, "/api/v1/runs/archive".to_owned()),
            (Method::POST, "/api/v1/runs/unarchive".to_owned()),
            (Method::POST, "/api/v1/runs/delete".to_owned()),
            (Method::GET, format!("/api/v1/runs/{other}/sandbox")),
        ] {
            assert_eq!(
                principal
                    .confine_worker_dispatch(&method, &path)
                    .unwrap_err()
                    .status(),
                axum::http::StatusCode::FORBIDDEN,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn sandbox_inventory_requires_stored_capability_and_exact_get_paths() {
        let run_id = Uuid::new_v4();
        let mut principal = ApiPrincipal::new(
            "org",
            "worker",
            vec![Uuid::new_v4()],
            None,
            PrincipalKind::Worker {
                credential_id: Uuid::nil(),
                run_id,
            },
        );
        assert_eq!(
            principal.require_sandbox_inventory().unwrap_err().status(),
            axum::http::StatusCode::FORBIDDEN
        );
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, "/api/v1/sandboxes")
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN
        );
        principal.sandbox_inventory = true;
        assert!(principal.require_sandbox_inventory().is_ok());
        for path in ["/api/v1/sandboxes", "/api/v1/sandboxes/provider-native-id"] {
            assert!(
                principal
                    .confine_worker_dispatch(&Method::GET, path)
                    .is_ok(),
                "{path}"
            );
            for method in [Method::HEAD, Method::POST, Method::PUT, Method::DELETE] {
                assert_eq!(
                    principal
                        .confine_worker_dispatch(&method, path)
                        .unwrap_err()
                        .status(),
                    axum::http::StatusCode::FORBIDDEN,
                    "{method} {path}"
                );
            }
        }
        for path in [
            "/api/v1/sandboxes/",
            "/api/v1/sandboxes/id/extra",
            "/api/v1/sandboxes/%2F",
            "/api/v1/sandboxes/%ZZ",
            &format!("/api/v1/sandboxes/id/runs/{run_id}"),
        ] {
            assert_eq!(
                principal
                    .confine_worker_dispatch(&Method::GET, path)
                    .unwrap_err()
                    .status(),
                axum::http::StatusCode::FORBIDDEN,
                "{path}"
            );
        }
        assert_eq!(
            principal.require_user().unwrap_err().status(),
            axum::http::StatusCode::FORBIDDEN
        );
        for kind in [
            PrincipalKind::Local,
            PrincipalKind::Session {
                credential_id: Uuid::nil(),
            },
            PrincipalKind::Token {
                credential_id: Uuid::nil(),
            },
        ] {
            let user = ApiPrincipal::new("org", "user", vec![Uuid::new_v4()], None, kind);
            assert!(user.require_user().is_ok());
            assert!(user.require_sandbox_inventory().is_ok());
        }
    }

    #[test]
    fn workers_are_refused_every_run_scoped_sandbox_operation() {
        let run_id = Uuid::new_v4();
        let mut principal = ApiPrincipal::new(
            "org",
            "worker",
            vec![Uuid::new_v4()],
            None,
            PrincipalKind::Worker {
                credential_id: Uuid::nil(),
                run_id,
            },
        );
        principal.sandbox_inventory = true;
        for suffix in [
            "preview",
            "ssh",
            "sandbox",
            "sandbox/services",
            "sandbox/files",
            "sandbox/file",
            "sandbox/vnc",
        ] {
            for method in [Method::GET, Method::POST, Method::PUT] {
                let path = format!("/api/v1/runs/{run_id}/{suffix}");
                assert_eq!(
                    principal
                        .confine_worker_dispatch(&method, &path)
                        .unwrap_err()
                        .status(),
                    axum::http::StatusCode::FORBIDDEN,
                    "{method} {path}"
                );
            }
        }
        let encoded = format!("/api/v1/runs/{run_id}/sandbox/%66iles");
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, &encoded)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN
        );
        for path in [
            format!("/api/v1/runs/{run_id}"),
            format!("/api/v1/runs/{run_id}/logs"),
            format!("/api/v1/runs/{run_id}/sandboxish"),
            format!("/api/v1/runs/{run_id}/sandbox/files/extra"),
        ] {
            assert!(
                principal
                    .confine_worker_dispatch(&Method::GET, &path)
                    .is_ok(),
                "{path}"
            );
        }
    }

    #[test]
    fn crockford_run_ids_round_trip_through_worker_confinement() {
        let run_id = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let mut encoded = String::new();
        let mut value = run_id.as_u128();
        for _ in 0..26 {
            const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
            encoded.push(ALPHABET[(value & 31) as usize] as char);
            value >>= 5;
        }
        assert_eq!(value, 0);
        let encoded = encoded.chars().rev().collect::<String>();
        let principal = ApiPrincipal::new(
            "org",
            "worker",
            vec![Uuid::new_v4()],
            None,
            PrincipalKind::Worker {
                credential_id: Uuid::nil(),
                run_id,
            },
        );
        assert!(
            principal
                .confine_worker_dispatch(&Method::GET, &format!("/api/v1/runs/{encoded}"))
                .is_ok()
        );
        assert!(
            principal
                .confine_worker_dispatch(
                    &Method::GET,
                    &format!("/api/v1/runs/{}", encoded.to_lowercase())
                )
                .is_ok()
        );
    }

    #[test]
    fn generated_tokens_have_256_bits_of_randomness() {
        let first = generate_token().unwrap_or_else(|error| panic!("token: {error}"));
        let second = generate_token().unwrap_or_else(|error| panic!("token: {error}"));
        assert_eq!(first.len(), 43);
        assert_ne!(first, second);
    }
}
