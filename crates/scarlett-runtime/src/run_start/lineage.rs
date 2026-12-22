use sqlx::{PgConnection, Postgres, Row, Transaction};

const MIGRATION: &str = include_str!("../../../../migrations/factory-pending-start-lineage.sql");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAttemptIdentity {
    pub pending_start_id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub lease_owner: String,
    pub claim_generation: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAttemptLineage {
    pub work_item_generation: i64,
    pub observed_parent: String,
    pub attempt_ordinal: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineageError {
    InvalidLineage,
    CounterExhausted,
}

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIGRATION).execute(&mut **tx).await?;
    Ok(())
}

pub fn pending_attempt_identity(
    pending_start_id: impl Into<String>,
    org_id: impl Into<String>,
    factory_project_id: impl Into<String>,
    work_item_id: impl Into<String>,
    lease_owner: impl Into<String>,
    claim_generation: i64,
) -> Result<PendingAttemptIdentity, LineageError> {
    let identity = PendingAttemptIdentity {
        pending_start_id: pending_start_id.into(),
        org_id: org_id.into(),
        factory_project_id: factory_project_id.into(),
        work_item_id: work_item_id.into(),
        lease_owner: lease_owner.into(),
        claim_generation,
    };
    if valid_identity(&identity) {
        Ok(identity)
    } else {
        Err(LineageError::InvalidLineage)
    }
}

pub async fn lock_pending_attempt(
    conn: &mut PgConnection,
    identity: &PendingAttemptIdentity,
) -> Result<Option<PendingAttemptLineage>, sqlx::Error> {
    if !valid_identity(identity) {
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT p.work_item_generation, p.observed_parent, p.attempt_ordinal
         FROM factory_pending_starts AS p
         JOIN factory_run_bindings AS b
           ON b.id = p.binding_id::uuid
          AND b.org_id = p.org_id
          AND b.factory_project_id = p.factory_project_id
         WHERE p.id = $1::uuid
           AND p.org_id = $2
           AND p.factory_project_id = $3
           AND b.work_item_id = $4
           AND b.status = 'active'
           AND p.status = 'leased'
           AND p.lease_owner = $5
           AND p.claim_generation = $6
           AND p.lease_expires_at > clock_timestamp()
           AND p.work_item_generation > 0
           AND p.observed_parent IS NOT NULL
           AND p.attempt_ordinal > 0
         FOR UPDATE OF p",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .bind(&identity.work_item_id)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(|row| {
        Ok(PendingAttemptLineage {
            work_item_generation: row.try_get("work_item_generation")?,
            observed_parent: row.try_get("observed_parent")?,
            attempt_ordinal: row.try_get("attempt_ordinal")?,
        })
    })
    .transpose()
}

pub async fn bind_initial_attempt(
    conn: &mut PgConnection,
    identity: &PendingAttemptIdentity,
    observed_parent: &str,
    attempt_ordinal: i64,
) -> Result<bool, sqlx::Error> {
    if !valid_identity(identity) || !valid_parent(observed_parent) || attempt_ordinal != 1 {
        return Ok(false);
    }
    let bound = sqlx::query_scalar::<_, bool>(
        "UPDATE factory_pending_starts AS p
         SET work_item_generation = 1,
             observed_parent = $7,
             attempt_ordinal = $8,
             updated_at = clock_timestamp()
         FROM factory_run_bindings AS b
         WHERE p.id = $1::uuid
           AND p.org_id = $2
           AND p.factory_project_id = $3
           AND b.id = p.binding_id::uuid
           AND b.org_id = p.org_id
           AND b.factory_project_id = p.factory_project_id
           AND b.work_item_id = $4
           AND b.status = 'active'
           AND p.status = 'leased'
           AND p.lease_owner = $5
           AND p.claim_generation = $6
           AND p.lease_expires_at > clock_timestamp()
           AND (
               (p.work_item_generation = 1 AND p.observed_parent IS NULL AND p.attempt_ordinal IS NULL)
               OR (p.work_item_generation = 1 AND p.observed_parent = $7 AND p.attempt_ordinal = $8)
           )
         RETURNING true",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .bind(&identity.work_item_id)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .bind(observed_parent)
    .bind(attempt_ordinal)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(bound == Some(true))
}

pub(crate) async fn advance_pending_attempt(
    conn: &mut PgConnection,
    identity: &PendingAttemptIdentity,
    expected_generation: i64,
    expected_parent: &str,
    expected_ordinal: i64,
    successor_parent: &str,
    successor_ordinal: i64,
) -> Result<bool, sqlx::Error> {
    if !valid_identity(identity)
        || expected_generation <= 0
        || expected_parent == successor_parent
        || !valid_parent(expected_parent)
        || !valid_parent(successor_parent)
        || next_attempt_ordinal(expected_ordinal) != Ok(successor_ordinal)
        || next_generation(expected_generation).is_err()
    {
        return Ok(false);
    }
    let advanced = sqlx::query_scalar::<_, bool>(
        "UPDATE factory_pending_starts AS p
         SET work_item_generation = p.work_item_generation + 1,
             observed_parent = $8,
             attempt_ordinal = $9,
             updated_at = clock_timestamp()
         FROM factory_run_bindings AS b
         WHERE p.id = $1::uuid
           AND p.org_id = $2
           AND p.factory_project_id = $3
           AND b.id = p.binding_id::uuid
           AND b.org_id = p.org_id
           AND b.factory_project_id = p.factory_project_id
           AND b.work_item_id = $4
           AND b.status = 'active'
           AND p.status = 'leased'
           AND p.lease_owner = $5
           AND p.claim_generation = $6
           AND p.lease_expires_at > clock_timestamp()
           AND p.work_item_generation = $7
           AND p.observed_parent = $10
           AND p.attempt_ordinal = $11
         RETURNING true",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .bind(&identity.work_item_id)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .bind(expected_generation)
    .bind(successor_parent)
    .bind(successor_ordinal)
    .bind(expected_parent)
    .bind(expected_ordinal)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(advanced == Some(true))
}

pub fn next_attempt_ordinal(current: i64) -> Result<i64, LineageError> {
    next_positive_counter(current)
}

pub fn next_generation(current: i64) -> Result<i64, LineageError> {
    next_positive_counter(current)
}

fn next_positive_counter(current: i64) -> Result<i64, LineageError> {
    if current <= 0 {
        return Err(LineageError::InvalidLineage);
    }
    current.checked_add(1).ok_or(LineageError::CounterExhausted)
}

fn valid_identity(identity: &PendingAttemptIdentity) -> bool {
    uuid::Uuid::parse_str(&identity.pending_start_id).is_ok()
        && valid_text(&identity.org_id, 256)
        && valid_text(&identity.factory_project_id, 256)
        && valid_text(&identity.work_item_id, 256)
        && valid_text(&identity.lease_owner, 512)
        && identity.claim_generation > 0
}

fn valid_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && !value.contains('\0')
}

fn valid_parent(parent: &str) -> bool {
    matches!(parent.len(), 40 | 64) && parent.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::{LineageError, next_attempt_ordinal, next_generation};

    #[test]
    fn generation_and_attempt_ordinal_advance_without_overflow() {
        assert_eq!(next_generation(1), Ok(2));
        assert_eq!(next_attempt_ordinal(1), Ok(2));
        assert_eq!(next_generation(0), Err(LineageError::InvalidLineage));
        assert_eq!(
            next_attempt_ordinal(i64::MAX),
            Err(LineageError::CounterExhausted)
        );
    }
}
