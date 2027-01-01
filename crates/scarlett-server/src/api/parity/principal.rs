use axum::extract::Request;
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
    local: bool,
}

impl ResolveInput {
    fn extract(request: &Request) -> Self {
        let view = crate::request_view::RequestView::from(request);
        let local_operator = crate::connection_metadata::local_operator(view);
        let local_flow = super::super::factory_request_gate::local_request(view);
        Self {
            bearer: bearer_token(request).map(str::to_owned),
            session: session_token(request).map(str::to_owned),
            local: local_operator && local_flow,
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

    pub fn require_worker_run(&self, run_id: Uuid) -> Result<(), ApiError> {
        match self.kind {
            PrincipalKind::Worker { run_id: actual, .. } if actual == run_id => Ok(()),
            PrincipalKind::Worker { .. } => Err(ApiError::forbidden()),
            _ => Err(ApiError::forbidden()),
        }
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
        let credentials = CredentialStore::new(pool.clone());
        if let Some(token) = input.bearer {
            return credentials.authenticate(&token, now).await;
        }
        if let Some(token) = input.session {
            return credentials.authenticate_session(&token, now).await;
        }
        if input.local {
            let projects = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM factory_projects WHERE org_id = 'local' ORDER BY updated_at DESC, id",
            )
            .fetch_all(pool)
            .await
            .map_err(|_| ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "Project lookup failed"))?;
            return Ok(Self::local(projects, None));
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
        {
            return Err(CredentialError::Invalid);
        }
        sqlx::query(
            "INSERT INTO scarlett_api_credentials \
             (id, token_hash, kind, org_id, user_id, project_ids, default_project_id, run_id, expires_at, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(credential.id)
        .bind(hash_token(credential.token).as_slice())
        .bind(credential.kind.as_str())
        .bind(credential.org_id)
        .bind(credential.user_id)
        .bind(credential.project_ids)
        .bind(credential.default_project_id)
        .bind(credential.run_id)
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
            "SELECT id, kind, org_id, user_id, project_ids, default_project_id, run_id, expires_at, revoked_at, created_at \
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
            "SELECT id, kind, org_id, user_id, project_ids, default_project_id, run_id, expires_at, revoked_at, created_at \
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
        Ok(ApiPrincipal::new(
            record.org_id,
            record.user_id,
            record.project_ids,
            record.default_project_id,
            principal_kind,
        ))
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

fn bearer_token(request: &Request) -> Option<&str> {
    let value = request.headers().get(AUTHORIZATION)?.to_str().ok()?;
    value
        .strip_prefix("Bearer ")
        .filter(|token| !token.is_empty())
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
    fn generated_tokens_have_256_bits_of_randomness() {
        let first = generate_token().unwrap_or_else(|error| panic!("token: {error}"));
        let second = generate_token().unwrap_or_else(|error| panic!("token: {error}"));
        assert_eq!(first.len(), 43);
        assert_ne!(first, second);
    }
}
