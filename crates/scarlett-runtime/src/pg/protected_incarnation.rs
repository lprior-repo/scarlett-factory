use sqlx::{PgConnection, Postgres, Row, Transaction};

mod guards;
mod schema;

pub use schema::{check_protected_incarnation_schema, ensure_protected_incarnation_schema};

pub const PROTECTED_ID_PREFIX: &str = "scarlett-queue:";
const MAX_IDENTITY_BYTES: usize = 256;
const LOCK_THREAD_RESOURCE: &str = r#"SELECT "resourceId" FROM public.scarlett_threads
    WHERE id OPERATOR(pg_catalog.=) $1 AND id COLLATE pg_catalog."C" OPERATOR(pg_catalog.=) $1 FOR UPDATE"#;
const SELECT_GRANT: &str = r#"SELECT thread_id, resource_id, org_id, user_id, profile_revision
    FROM public.scarlett_protected_incarnations WHERE thread_id OPERATOR(pg_catalog.=) $1"#;

struct ProtectedThreadId<'a>(&'a str);

impl<'a> ProtectedThreadId<'a> {
    fn parse(id: &'a str) -> Result<Self, ProtectedIncarnationError> {
        let Some(uuid) = id.strip_prefix(PROTECTED_ID_PREFIX) else {
            return Err(ProtectedIncarnationError::InvalidScope);
        };
        let canonical = uuid.len() == 36
            && uuid.bytes().enumerate().all(|(offset, byte)| match offset {
                8 | 13 | 18 | 23 => byte == b'-',
                14 => byte == b'4',
                19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
                _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
            });
        if canonical {
            Ok(Self(id))
        } else {
            Err(ProtectedIncarnationError::InvalidScope)
        }
    }
}

#[derive(PartialEq, Eq)]
struct ResourceId<'a>(&'a str);
#[derive(PartialEq, Eq)]
struct OrgId<'a>(&'a str);
#[derive(PartialEq, Eq)]
struct UserId<'a>(&'a str);
#[derive(PartialEq, Eq)]
struct ProfileRevision(i64);

#[derive(PartialEq, Eq)]
struct Scope<'a> {
    resource: ResourceId<'a>,
    org: OrgId<'a>,
    user: UserId<'a>,
    profile: ProfileRevision,
}

impl<'a> Scope<'a> {
    fn parse(
        resource: &'a str,
        org: &'a str,
        user: &'a str,
        profile: i64,
    ) -> Result<Self, ProtectedIncarnationError> {
        if profile < 1
            || [resource, org, user].into_iter().any(|value| {
                !(1..=MAX_IDENTITY_BYTES).contains(&value.len()) || value.as_bytes().contains(&0)
            })
        {
            return Err(ProtectedIncarnationError::InvalidScope);
        }
        Ok(Self {
            resource: ResourceId(resource),
            org: OrgId(org),
            user: UserId(user),
            profile: ProfileRevision(profile),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardRefusal {
    DeleteRefused,
    RewriteRefused,
    NamespaceWithoutGrant,
    GrantImmutable,
    SchemaMissing,
    GrantResourceMismatch,
    ChildScopeReserved,
    ProvisioningUnavailable,
}

impl GuardRefusal {
    pub fn from_sqlx(error: &sqlx::Error) -> Option<Self> {
        match error.as_database_error()?.code().as_deref()? {
            "SQ103" => Some(Self::DeleteRefused),
            "SQ104" => Some(Self::RewriteRefused),
            "SQ105" => Some(Self::NamespaceWithoutGrant),
            "SQ106" => Some(Self::GrantImmutable),
            "SQ107" => Some(Self::SchemaMissing),
            "SQ108" => Some(Self::GrantResourceMismatch),
            "SQ109" => Some(Self::ChildScopeReserved),
            "SQ110" => Some(Self::ProvisioningUnavailable),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProtectedIncarnationError {
    #[error("protected incarnation storage failed at {operation}")]
    Sql {
        operation: &'static str,
        source: sqlx::Error,
    },
    #[error("protected incarnation schema requires a writable UTF-8 PostgreSQL 13+ primary")]
    UnsupportedDatabase,
    #[error("missing or incompatible protected incarnation schema at {0}")]
    IncompatibleSchema(&'static str),
    #[error("protected incarnation schema is busy at {0}")]
    SchemaBusy(&'static str),
    #[error("reserved data exists in {0}; dormant protection cannot adopt it")]
    DirtyReservedData(&'static str),
    #[error(
        "protected incarnation schema operation timed out; check rather than replay an unconfirmed install"
    )]
    SchemaTimeout,
    #[error("protected incarnation schema commit was not confirmed; check before retrying")]
    SchemaCommitUnconfirmed(#[source] sqlx::Error),
    #[error("invalid protected incarnation scope")]
    InvalidScope,
    #[error("protected incarnation scope was refused")]
    ScopeRefused,
    #[error("inconsistent protected incarnation evidence")]
    InconsistentEvidence,
}

fn sql(operation: &'static str) -> impl Fn(sqlx::Error) -> ProtectedIncarnationError {
    move |source| ProtectedIncarnationError::Sql { operation, source }
}

pub async fn check_protected_incarnation_scope(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    resource_id: &str,
    authenticated_org_id: &str,
    authenticated_user_id: &str,
    pinned_profile_revision: i64,
) -> Result<(), ProtectedIncarnationError> {
    let id = ProtectedThreadId::parse(thread_id)?;
    let expected = Scope::parse(
        resource_id,
        authenticated_org_id,
        authenticated_user_id,
        pinned_profile_revision,
    )?;
    let parent: Option<Option<String>> = sqlx::query_scalar(LOCK_THREAD_RESOURCE)
        .bind(id.0)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql("lock_thread"))?;
    let Some(Some(parent_resource)) = parent else {
        return Err(ProtectedIncarnationError::ScopeRefused);
    };
    if parent_resource != expected.resource.0 {
        return Err(ProtectedIncarnationError::ScopeRefused);
    }
    check_grant(tx, id, expected).await
}

async fn check_grant(
    conn: &mut PgConnection,
    id: ProtectedThreadId<'_>,
    expected: Scope<'_>,
) -> Result<(), ProtectedIncarnationError> {
    let row = sqlx::query(SELECT_GRANT)
        .bind(id.0)
        .fetch_optional(conn)
        .await
        .map_err(sql("read_scope"))?
        .ok_or(ProtectedIncarnationError::ScopeRefused)?;
    let decode = sql("decode_scope");
    let stored_id = ProtectedThreadId::parse(row.try_get("thread_id").map_err(&decode)?)
        .map_err(|_| ProtectedIncarnationError::InconsistentEvidence)?;
    let actual = Scope::parse(
        row.try_get("resource_id").map_err(&decode)?,
        row.try_get("org_id").map_err(&decode)?,
        row.try_get("user_id").map_err(&decode)?,
        row.try_get("profile_revision").map_err(decode)?,
    )
    .map_err(|_| ProtectedIncarnationError::InconsistentEvidence)?;
    if stored_id.0 != id.0 || actual.resource != expected.resource {
        return Err(ProtectedIncarnationError::InconsistentEvidence);
    }
    if actual != expected {
        return Err(ProtectedIncarnationError::ScopeRefused);
    }
    Ok(())
}
