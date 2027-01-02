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

pub(crate) struct ResolveInput {
    bearer: Option<String>,
    session: Option<String>,
    malformed_credential: bool,
    local: bool,
}

impl ResolveInput {
    pub(crate) fn extract(request: &Request) -> Self {
        Self::from_view(crate::request_view::RequestView::from(request))
    }

    pub(crate) fn extract_view(view: crate::request_view::RequestView<'_>) -> Self {
        Self::from_view(view)
    }

    fn from_view(view: crate::request_view::RequestView<'_>) -> Self {
        let local_operator = crate::connection_metadata::local_operator(view);
        let local_flow = super::super::request_gate::local_request(view)
            || super::super::request_gate::browser_api_read_view(view.method, view)
            || super::super::request_gate::browser_read(view);
        let bearer = bearer_token(view.headers).map(str::to_owned);
        let session = session_token(view.headers).map(str::to_owned);
        let malformed_credential = (view.headers.contains_key(AUTHORIZATION)
            && bearer.is_none())
            || (has_session_cookie(view.headers) && session.is_none());
        Self {
            bearer,
            session,
            malformed_credential,
            local: local_operator && local_flow && !malformed_credential
                && !super::super::auth::sign_in_configured(view.extensions),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrincipalKind {
    Local,
    Operator,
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
    operator_project_id: Option<Uuid>,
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
            operator_project_id: None,
        }
    }

    pub fn with_sandbox_inventory(mut self, enabled: bool) -> Self {
        self.sandbox_inventory = enabled;
        self
    }

    pub fn operator(project_id: Option<Uuid>, org_id: String) -> Self {
        let mut principal = Self::new(
            org_id,
            "operator",
            project_id.into_iter().collect(),
            project_id,
            PrincipalKind::Operator,
        );
        principal.operator_project_id = project_id;
        principal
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
        matches!(self.kind, PrincipalKind::Local) || self.projects.contains(&project_id)
    }

    pub fn identity_key(&self) -> String {
        match &self.kind {
            PrincipalKind::Session { credential_id }
            | PrincipalKind::Token { credential_id }
            | PrincipalKind::Worker { credential_id, .. } => {
                format!("credential:{credential_id}")
            }
            PrincipalKind::Operator => "operator".to_owned(),
            PrincipalKind::Local => "local".to_owned(),
        }
    }

    pub fn operator_project_id(&self) -> Option<Uuid> {
        self.operator_project_id
    }

    pub fn credential_id(&self) -> Option<Uuid> {
        match &self.kind {
            PrincipalKind::Session { credential_id }
            | PrincipalKind::Token { credential_id }
            | PrincipalKind::Worker { credential_id, .. } => Some(*credential_id),
            PrincipalKind::Local | PrincipalKind::Operator => None,
        }
    }

    pub fn require_user(&self) -> Result<(), ApiError> {
        match self.kind {
            PrincipalKind::Local
            | PrincipalKind::Operator
            | PrincipalKind::Session { .. }
            | PrincipalKind::Token { .. } => Ok(()),
            PrincipalKind::Worker { .. } => Err(ApiError::forbidden()),
        }
    }

    pub fn run_tools(&self) -> bool {
        self.run_tools
    }

    pub fn require_sandbox_inventory(&self) -> Result<(), ApiError> {
        match self.kind {
            PrincipalKind::Local
            | PrincipalKind::Operator
            | PrincipalKind::Session { .. }
            | PrincipalKind::Token { .. } => Ok(()),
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
        if worker_operation_allowed(self.run_tools, self.sandbox_inventory, method, path, run_id) {
            return Ok(());
        }
        Err(ApiError::forbidden())
    }

    pub async fn local_for_request(pool: &PgPool) -> Result<Self, ApiError> {
        let projects = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM projects WHERE org_id = 'local' ORDER BY updated_at DESC, id",
        )
        .fetch_all(pool)
        .await
        .map_err(|error| {
            tracing::error!(%error, "local project lookup failed");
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

    pub(crate) async fn resolve_input(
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
            return Ok(Self::local(Vec::new(), None));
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

#[derive(Clone, Debug)]
pub struct IssuedCredential {
    pub id: Uuid,
    pub token: String,
}

#[derive(Clone, Debug)]
pub struct IssueCredential<'a> {
    pub kind: CredentialKind,
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub project_ids: &'a [Uuid],
    pub default_project_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub sandbox_inventory: bool,
    pub run_tools: bool,
    pub expires_at: Timestamp,
    pub now: Timestamp,
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("credential store failed")]
    Store(#[from] sqlx::Error),
    #[error("credential generation failed")]
    Generation,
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

    pub async fn issue(
        &self,
        request: IssueCredential<'_>,
    ) -> Result<IssuedCredential, CredentialError> {
        let id = Uuid::new_v4();
        let token = generate_token().map_err(|_| CredentialError::Generation)?;
        self.insert(NewCredential {
            id,
            token: &token,
            kind: request.kind,
            org_id: request.org_id,
            user_id: request.user_id,
            project_ids: request.project_ids,
            default_project_id: request.default_project_id,
            run_id: request.run_id,
            sandbox_inventory: request.sandbox_inventory,
            run_tools: request.run_tools,
            expires_at: request.expires_at,
            created_at: request.now,
        })
        .await?;
        Ok(IssuedCredential { id, token })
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

    pub async fn reauthorize(
        &self,
        credential_id: Uuid,
        now: Timestamp,
    ) -> Result<ApiPrincipal, ApiError> {
        let record = sqlx::query_as::<_, PgCredentialRecord>(
            "SELECT id, kind, org_id, user_id, project_ids, default_project_id, run_id, sandbox_inventory, run_tools, expires_at, revoked_at, created_at \
             FROM scarlett_api_credentials WHERE id = $1",
        )
        .bind(credential_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| {
            ApiError::new(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Credential lookup failed",
            )
        })?
        .map(CredentialRecord::from)
        .ok_or_else(|| ApiError::unauthorized_with_code("access_token_invalid"))?;
        let kind = CredentialKind::from_str(&record.kind)
            .ok_or_else(|| ApiError::unauthorized_with_code("access_token_invalid"))?;
        self.principal_for(record, kind, now)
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

    pub async fn credential_active(
        &self,
        credential_id: Uuid,
        now: Timestamp,
    ) -> Result<bool, CredentialError> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (\
             SELECT 1 FROM scarlett_api_credentials \
             WHERE id = $1 AND revoked_at IS NULL \
             AND expires_at > $2::timestamptz)",
        )
        .bind(credential_id)
        .bind(PgTimestamp(now))
        .fetch_one(&self.pool)
        .await
        .map_err(CredentialError::Store)
    }

    pub async fn rotate_session(
        &self,
        credential_id: Uuid,
        org_id: &str,
        user_id: &str,
        token: &str,
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<bool, CredentialError> {
        let result = sqlx::query(
            "WITH previous AS (UPDATE scarlett_api_credentials SET revoked_at = $4 \
             WHERE id = $1 AND org_id = $2 AND user_id = $3 AND kind = 'session' \
             AND revoked_at IS NULL AND expires_at > $4 RETURNING org_id, user_id, project_ids, default_project_id) \
             INSERT INTO scarlett_api_credentials \
             (id, token_hash, kind, org_id, user_id, project_ids, default_project_id, run_id, sandbox_inventory, run_tools, expires_at, created_at) \
             SELECT $5, $6, 'session', org_id, user_id, project_ids, default_project_id, NULL, false, false, $7, $4 FROM previous",
        )
        .bind(credential_id)
        .bind(org_id)
        .bind(user_id)
        .bind(PgTimestamp(now))
        .bind(Uuid::new_v4())
        .bind(hash_token(token).as_slice())
        .bind(PgTimestamp(expires_at))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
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

    pub async fn revoke(
        &self,
        credential_id: Uuid,
        org_id: &str,
        now: Timestamp,
    ) -> Result<bool, CredentialError> {
        let result = sqlx::query(
            "UPDATE scarlett_api_credentials SET revoked_at = $3 \
             WHERE id = $1 AND org_id = $2 AND revoked_at IS NULL",
        )
        .bind(credential_id)
        .bind(org_id)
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
        let kind = CredentialKind::from_str(&record.kind)
            .ok_or_else(|| ApiError::unauthorized_with_code("access_token_invalid"))?;
        if (session_only && kind != CredentialKind::Session)
            || (!session_only && kind == CredentialKind::Session)
        {
            return Err(ApiError::unauthorized_with_code("access_token_invalid"));
        }
        self.principal_for(record, kind, now)
    }

    fn principal_for(
        &self,
        record: CredentialRecord,
        kind: CredentialKind,
        now: Timestamp,
    ) -> Result<ApiPrincipal, ApiError> {
        if record.revoked_at.is_some() {
            return Err(ApiError::unauthorized_with_code("access_token_invalid"));
        }
        if record.expires_at <= now {
            return Err(ApiError::unauthorized_with_code("access_token_expired"));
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

fn worker_operation_allowed(
    run_tools: bool,
    sandbox_inventory: bool,
    method: &Method,
    path: &str,
    run_id: Uuid,
) -> bool {
    let Some(segments) = worker_path_segments(path) else {
        return false;
    };
    let segments = segments.iter().map(String::as_str).collect::<Vec<_>>();
    if sandbox_inventory && method == Method::GET {
        match segments.as_slice() {
            ["api", "v1", "sandboxes"] | ["api", "v1", "sandboxes", _] => return true,
            _ => {}
        }
    }
    if run_tools && method == Method::POST {
        match segments.as_slice() {
            ["api", "v1", "runs"] => return true,
            ["api", "v1", "runs", id, "start"] => {
                return parse_run_id(id).is_some();
            }
            _ => {}
        }
    }
    let (id, rest) = match segments.as_slice() {
        ["api", "logs", id] if method == Method::GET => (*id, &[][..]),
        ["api", "v1", "runs", id, rest @ ..] => (*id, rest),
        _ => return false,
    };
    if parse_run_id(id) != Some(run_id) {
        return false;
    }
    let read = method == Method::GET;
    let write = method == Method::POST;
    match rest {
        [] => read,
        ["blobs"] => write,
        ["blobs", _] => read,
        ["artifacts", "content", _] => method == Method::PUT,
        ["artifacts"] | ["artifacts", "download"] => read,
        ["stages", _, "artifacts"] | ["stages", _, "artifacts", "download"] => read,
        _ => false,
    }
}

fn worker_path_segments(path: &str) -> Option<Vec<String>> {
    if path.len() < 2 || !path.starts_with('/') || path.ends_with('/') {
        return None;
    }
    path[1..]
        .split('/')
        .map(|segment| {
            if encodes_unreserved_character(segment) {
                return None;
            }
            let decoded = crate::spa::percent_decode(segment)?;
            if decoded.is_empty() || decoded.contains('/') {
                return None;
            }
            Some(decoded.into_owned())
        })
        .collect()
}

fn encodes_unreserved_character(segment: &str) -> bool {
    segment.split('%').skip(1).any(|encoded| {
        encoded
            .get(..2)
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
            .is_some_and(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
            })
    })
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

fn bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    value
        .strip_prefix("Bearer ")
        .filter(|token| !token.is_empty())
}

pub(crate) fn has_explicit_credential(request: &Request) -> bool {
    has_explicit_credential_headers(request.headers())
}

pub(crate) fn has_explicit_credential_headers(
    headers: &axum::http::HeaderMap,
) -> bool {
    headers.contains_key(AUTHORIZATION) || has_session_cookie(headers)
}

pub(in crate::units) fn has_session_cookie(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, _)| name == SESSION_COOKIE)
}

fn session_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(name, value)| (name == SESSION_COOKIE && !value.is_empty()).then_some(value))
}

#[cfg(test)]
#[path = "principal/tests.rs"]
mod tests;
