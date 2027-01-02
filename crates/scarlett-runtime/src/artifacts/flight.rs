//! Durable, PostgreSQL-coordinated single-flight work for immutable actions.
//!
//! Stable subscriber IDs let callers cancel their own demand without erasing
//! another caller's interest. Claims use monotonically increasing generations
//! so a worker that resumes after lease takeover cannot publish stale output.

use std::{future::Future, io, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};

use super::{ArtifactStore, access::AuthorizedAccess, action_key::ActionInputs};

const FLIGHTS: &str = "scarlett_action_flights";
const SUBSCRIBERS: &str = "scarlett_action_flight_subscribers";
const MAX_ID_BYTES: usize = 256;
const MAX_SUBSCRIBERS: i64 = 1024;
const MIN_LEASE: Duration = Duration::from_millis(1);
const MAX_LEASE: Duration = Duration::from_secs(24 * 60 * 60);

/// PostgreSQL-backed claims and shared subscriber demand for action work.
///
/// Call [`ActionFlightLedger::initialize`] once per pool `search_path` before
/// using this ledger. All table names are intentionally unqualified: the DDL
/// and queries resolve in the same schema selected by that connection's
/// `search_path`, including private test schemas.
#[derive(Clone)]
pub struct ActionFlightLedger {
    pool: PgPool,
    #[cfg(test)]
    blocked_observer: Option<tokio::sync::mpsc::Sender<()>>,
}

/// A worker's fenced right to publish for one action generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionLease {
    action_key: [u8; 32],
    generation: i64,
    owner_id: String,
}

impl ActionLease {
    /// Returns the canonical action key.
    pub fn action_key(&self) -> [u8; 32] {
        self.action_key
    }

    /// Returns this lease's monotonically increasing generation.
    pub fn generation(&self) -> i64 {
        self.generation
    }

    /// Returns the stable worker ID holding this lease.
    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }
}

/// Outcome of attempting to acquire an action lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimResult {
    /// This caller acquired a new generation and may perform the action.
    Acquired(ActionLease),
    /// Another live worker currently owns the action lease.
    Busy {
        generation: i64,
        expires_at: DateTime<Utc>,
    },
    /// A prior generation has already published a verified artifact.
    Published { artifact_digest: String },
}

/// Result of registering one stable subscriber ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    inserted: bool,
    subscriber_count: usize,
}

impl Subscription {
    /// Whether this call added the stable ID rather than finding it already set.
    pub fn inserted(&self) -> bool {
        self.inserted
    }

    /// Number of active subscriber IDs after this call.
    pub fn subscriber_count(&self) -> usize {
        self.subscriber_count
    }
}

/// Failures from action-flight input validation, durable claims, or publication.
#[derive(Debug, thiserror::Error)]
pub enum FlightError {
    /// At least one action input is missing, mutable, empty, or overlong.
    #[error("action inputs do not have a stable digest")]
    InvalidActionInputs,
    /// A caller-supplied stable ID is empty, too long, or contains controls.
    #[error("invalid {kind}; IDs must contain 1..={MAX_ID_BYTES} printable bytes")]
    InvalidId { kind: &'static str },
    /// Lease length is below 1ms or above 24 hours.
    #[error("lease duration must be between 1ms and 24h")]
    InvalidLeaseDuration,
    /// This action already has the maximum number of distinct subscribers.
    #[error("action has reached its subscriber limit")]
    SubscriberLimit,
    /// A stale generation attempted publication after a later takeover.
    #[error(
        "stale action generation for {action_key:?}: expected {expected_generation}, actual {actual_generation}"
    )]
    StaleGeneration {
        action_key: [u8; 32],
        expected_generation: i64,
        actual_generation: i64,
    },
    /// The generation is current, but the owner or unexpired lease is not.
    #[error("action lease is expired or is no longer owned by this worker")]
    LeaseLost,
    /// The action row disappeared unexpectedly.
    #[error("action flight record was not found")]
    ActionNotFound,
    /// A published result cannot be replaced with different content.
    #[error("action already published {existing_digest}, not {attempted_digest}")]
    ArtifactConflict {
        existing_digest: String,
        attempted_digest: String,
    },
    /// A database row violates the flight-ledger invariants.
    #[error("action flight database row violates its invariants")]
    InvalidRecord,
    /// PostgreSQL operation failed.
    #[error("action flight PostgreSQL operation failed: {0}")]
    Database(#[from] sqlx::Error),
    /// ArtifactStore could not verify the referenced immutable object.
    #[error("action artifact verification failed: {0}")]
    ArtifactStore(#[from] io::Error),
    #[error("artifact shard is busy; try again")]
    ArtifactBusy,
}

impl ActionFlightLedger {
    /// Creates a ledger using this pool's connection configuration.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            #[cfg(test)]
            blocked_observer: None,
        }
    }

    #[cfg(test)]
    fn with_blocked_observer(mut self, observer: tokio::sync::mpsc::Sender<()>) -> Self {
        self.blocked_observer = Some(observer);
        self
    }

    /// Creates the ledger tables in this pool's active `search_path` schema.
    pub async fn initialize(&self) -> Result<(), FlightError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('scarlett_action_flights_schema'))")
            .execute(&mut *tx)
            .await?;
        sqlx::query(&format!(
            "CREATE TABLE IF NOT EXISTS {FLIGHTS} (\
                 action_key BYTEA PRIMARY KEY CHECK (octet_length(action_key) = 32),\
                 generation BIGINT NOT NULL CHECK (generation >= 0),\
                 owner_id TEXT,\
                 lease_expires_at TIMESTAMPTZ,\
                 artifact_digest TEXT,\
                 created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),\
                 updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),\
                 CHECK ((owner_id IS NULL) = (lease_expires_at IS NULL)),\
                 CHECK (artifact_digest IS NULL OR owner_id IS NULL),\
                 CHECK (artifact_digest IS NULL OR artifact_digest ~ '^[0-9a-f]{{64}}$')\
             )"
        ))
        .execute(&mut *tx)
        .await?;
        sqlx::query(&format!(
            "CREATE TABLE IF NOT EXISTS {SUBSCRIBERS} (\
                 action_key BYTEA NOT NULL REFERENCES {FLIGHTS}(action_key) ON DELETE CASCADE,\
                 subscriber_id TEXT NOT NULL CHECK (octet_length(subscriber_id) BETWEEN 1 AND {MAX_ID_BYTES}),\
                 created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),\
                 PRIMARY KEY (action_key, subscriber_id)\
             )"
        ))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Adds a subscriber unless its stable ID is already registered.
    ///
    /// Subscriber counts are serialized per action and bounded at 1024. A
    /// duplicate ID is idempotent and does not consume another slot.
    pub async fn subscribe(
        &self,
        inputs: &ActionInputs,
        subscriber_id: &str,
    ) -> Result<Subscription, FlightError> {
        let key = action_key(inputs)?;
        validate_id(subscriber_id, "subscriber")?;
        let mut tx = self.pool.begin().await?;
        lock_action(&mut tx, &key).await?;
        sqlx::query(&format!(
            "INSERT INTO {FLIGHTS} (action_key, generation) VALUES ($1, 0) ON CONFLICT (action_key) DO NOTHING"
        ))
        .bind(key.as_slice())
        .execute(&mut *tx)
        .await?;
        let existing = sqlx::query_scalar::<_, bool>(&format!(
            "SELECT EXISTS (SELECT 1 FROM {SUBSCRIBERS} WHERE action_key = $1 AND subscriber_id = $2)"
        ))
        .bind(key.as_slice())
        .bind(subscriber_id)
        .fetch_one(&mut *tx)
        .await?;
        let count = subscriber_count_in_tx(&mut tx, &key).await?;
        if count > MAX_SUBSCRIBERS {
            return Err(FlightError::InvalidRecord);
        }
        if !existing && count >= MAX_SUBSCRIBERS {
            return Err(FlightError::SubscriberLimit);
        }
        let inserted = sqlx::query(&format!(
            "INSERT INTO {SUBSCRIBERS} (action_key, subscriber_id) VALUES ($1, $2) ON CONFLICT DO NOTHING RETURNING true"
        ))
        .bind(key.as_slice())
        .bind(subscriber_id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        let count = if inserted { count + 1 } else { count };
        tx.commit().await?;
        Ok(Subscription {
            inserted,
            subscriber_count: usize::try_from(count).map_err(|_| FlightError::InvalidRecord)?,
        })
    }

    /// Removes only this stable subscriber ID, preserving other callers' demand.
    pub async fn cancel_subscription(
        &self,
        inputs: &ActionInputs,
        subscriber_id: &str,
    ) -> Result<bool, FlightError> {
        let key = action_key(inputs)?;
        validate_id(subscriber_id, "subscriber")?;
        let mut tx = self.pool.begin().await?;
        lock_action(&mut tx, &key).await?;
        let removed = sqlx::query(&format!(
            "DELETE FROM {SUBSCRIBERS} WHERE action_key = $1 AND subscriber_id = $2"
        ))
        .bind(key.as_slice())
        .bind(subscriber_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        tx.commit().await?;
        Ok(removed)
    }

    /// Returns the number of active, distinct subscriber IDs for this action.
    pub async fn subscriber_count(&self, inputs: &ActionInputs) -> Result<usize, FlightError> {
        let key = action_key(inputs)?;
        let count = sqlx::query_scalar::<_, i64>(&format!(
            "SELECT count(*) FROM {SUBSCRIBERS} WHERE action_key = $1"
        ))
        .bind(key.as_slice())
        .fetch_one(&self.pool)
        .await?;
        if count > MAX_SUBSCRIBERS {
            return Err(FlightError::InvalidRecord);
        }
        usize::try_from(count).map_err(|_| FlightError::InvalidRecord)
    }

    /// Acquires the next generation after a prior lease expires, or reports
    /// the still-live owner or an already-published action.
    pub async fn claim(
        &self,
        inputs: &ActionInputs,
        owner_id: &str,
        lease: Duration,
    ) -> Result<ClaimResult, FlightError> {
        let key = action_key(inputs)?;
        validate_id(owner_id, "owner")?;
        let lease_ms = lease_millis(lease)?;
        let mut tx = self.pool.begin().await?;
        lock_action(&mut tx, &key).await?;
        sqlx::query(&format!(
            "INSERT INTO {FLIGHTS} (action_key, generation) VALUES ($1, 0) ON CONFLICT (action_key) DO NOTHING"
        ))
        .bind(key.as_slice())
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query(&format!(
            "SELECT generation, owner_id, lease_expires_at, artifact_digest, clock_timestamp() AS now \
             FROM {FLIGHTS} WHERE action_key = $1 FOR UPDATE"
        ))
        .bind(key.as_slice())
        .fetch_one(&mut *tx)
        .await?;
        let generation: i64 = row.try_get("generation")?;
        if generation < 0 {
            return Err(FlightError::InvalidRecord);
        }
        let owner: Option<String> = row.try_get("owner_id")?;
        let expiry: Option<DateTime<Utc>> = row.try_get("lease_expires_at")?;
        let database_now: DateTime<Utc> = row.try_get("now")?;
        if let Some(artifact_digest) = row.try_get::<Option<String>, _>("artifact_digest")? {
            tx.commit().await?;
            return Ok(ClaimResult::Published { artifact_digest });
        }
        if owner.is_some()
            && expiry
                .as_ref()
                .is_some_and(|expires_at| expires_at > &database_now)
        {
            let expires_at = expiry.ok_or(FlightError::InvalidRecord)?;
            tx.commit().await?;
            return Ok(ClaimResult::Busy {
                generation,
                expires_at,
            });
        }
        let next_generation = generation
            .checked_add(1)
            .ok_or(FlightError::InvalidRecord)?;
        let leased = sqlx::query(&format!(
            "UPDATE {FLIGHTS} SET generation = $2, owner_id = $3, \
                 lease_expires_at = clock_timestamp() + ($4::bigint * interval '1 millisecond'), \
                 updated_at = clock_timestamp() \
             WHERE action_key = $1 AND generation = $5 AND artifact_digest IS NULL \
               AND (lease_expires_at IS NULL OR lease_expires_at <= clock_timestamp())"
        ))
        .bind(key.as_slice())
        .bind(next_generation)
        .bind(owner_id)
        .bind(lease_ms)
        .bind(generation)
        .execute(&mut *tx)
        .await?;
        if leased.rows_affected() == 0 {
            let row = sqlx::query(&format!(
                "SELECT generation, owner_id, lease_expires_at, artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind(key.as_slice())
            .fetch_one(&mut *tx)
            .await?;
            let generation: i64 = row.try_get("generation")?;
            let artifact_digest: Option<String> = row.try_get("artifact_digest")?;
            if let Some(artifact_digest) = artifact_digest {
                tx.commit().await?;
                return Ok(ClaimResult::Published { artifact_digest });
            }
            let expires_at = row
                .try_get::<Option<DateTime<Utc>>, _>("lease_expires_at")?
                .ok_or(FlightError::InvalidRecord)?;
            tx.commit().await?;
            return Ok(ClaimResult::Busy {
                generation,
                expires_at,
            });
        }
        tx.commit().await?;
        Ok(ClaimResult::Acquired(ActionLease {
            action_key: key,
            generation: next_generation,
            owner_id: owner_id.to_owned(),
        }))
    }

    pub async fn publish(
        &self,
        lease: &ActionLease,
        artifact_digest: &str,
        store: &ArtifactStore,
        access: &AuthorizedAccess,
    ) -> Result<bool, FlightError> {
        self.publish_inner(lease, artifact_digest, store, access, || async { Ok(()) })
            .await
    }

    async fn publish_inner<F, Fut>(
        &self,
        lease: &ActionLease,
        artifact_digest: &str,
        store: &ArtifactStore,
        access: &AuthorizedAccess,
        before_pin_finish: F,
    ) -> Result<bool, FlightError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = io::Result<()>>,
    {
        validate_artifact_digest(artifact_digest)?;
        let mut tx = self.pool.begin().await?;
        lock_action(&mut tx, &lease.action_key).await?;
        let existing_digest = validate_publish_state(&mut tx, lease, artifact_digest).await?;
        let pin = match self
            .pin_scoped_exclusive_until_available(store, artifact_digest, access)
            .await
        {
            Ok(pin) => pin,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tx.rollback().await?;
                return Err(FlightError::ArtifactBusy);
            }
            Err(error) => {
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                ) {
                    if let Some(existing_digest) = &existing_digest {
                        invalidate_locked_result(
                            &mut tx,
                            &lease.action_key,
                            lease.generation,
                            existing_digest,
                        )
                        .await?;
                    } else {
                        invalidate_locked_lease(&mut tx, lease).await?;
                    }
                    tx.commit().await?;
                }
                return Err(FlightError::ArtifactStore(error));
            }
        };

        if let Err(error) = before_pin_finish().await {
            if existing_digest.is_none() {
                invalidate_locked_lease(&mut tx, lease).await?;
                tx.commit().await?;
            }
            pin.release_without_verifying();
            return Err(FlightError::ArtifactStore(error));
        }
        let pin = match Self::verify_pin_off_runtime(pin).await {
            Ok(pin) => pin,
            Err(error) => {
                if let Some(existing_digest) = &existing_digest {
                    if !invalidate_locked_result(
                        &mut tx,
                        &lease.action_key,
                        lease.generation,
                        existing_digest,
                    )
                    .await?
                    {
                        tx.rollback().await?;
                        return Err(FlightError::ArtifactStore(error));
                    }
                } else if !invalidate_locked_lease(&mut tx, lease).await? {
                    tx.rollback().await?;
                    return Err(FlightError::ArtifactStore(error));
                }
                tx.commit().await?;
                return Err(FlightError::ArtifactStore(error));
            }
        };
        if existing_digest.is_some() {
            tx.commit().await?;
            drop(pin);
            return Ok(false);
        }
        let accepted = sqlx::query(&format!(
            "UPDATE {FLIGHTS} SET artifact_digest = $4, owner_id = NULL, lease_expires_at = NULL, updated_at = clock_timestamp() WHERE action_key = $1 AND generation = $2 AND owner_id = $3 AND artifact_digest IS NULL AND lease_expires_at > clock_timestamp() RETURNING true"
        ))
        .bind(lease.action_key.as_slice())
        .bind(lease.generation)
        .bind(&lease.owner_id)
        .bind(artifact_digest)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        if !accepted {
            return Err(FlightError::LeaseLost);
        }
        tx.commit().await?;
        drop(pin);
        Ok(true)
    }

    async fn verify_pin_off_runtime(
        mut pin: crate::artifacts::ArtifactPin,
    ) -> io::Result<crate::artifacts::ArtifactPin> {
        tokio::task::spawn_blocking(move || {
            pin.verify()?;
            Ok(pin)
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn pin_scoped_exclusive_until_available(
        &self,
        store: &ArtifactStore,
        artifact_digest: &str,
        access: &AuthorizedAccess,
    ) -> io::Result<crate::artifacts::ArtifactPin> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut attempt = 0_u8;
        loop {
            let store = ArtifactStore {
                root: store.root.clone(),
                remote: store.remote.clone(),
                #[cfg(unix)]
                root_dir: Arc::clone(&store.root_dir),
            };
            let artifact_digest = artifact_digest.to_owned();
            let access = access.clone();
            let result = tokio::task::spawn_blocking(move || {
                store.pin_scoped_authorized(&artifact_digest, &access, true)
            })
            .await
            .map_err(io::Error::other)?;
            match result {
                Ok(pin) => return Ok(pin),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    #[cfg(test)]
                    if let Some(observer) = &self.blocked_observer {
                        let _ = observer.try_send(());
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(io::Error::from(io::ErrorKind::WouldBlock));
                    }
                    attempt = attempt.wrapping_add(1);
                    tokio::time::sleep(Duration::from_millis(2 + u64::from(attempt % 7))).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn invalidate_action_result(
        &self,
        key: &[u8; 32],
        artifact_digest: &str,
    ) -> Result<(), FlightError> {
        let mut tx = self.pool.begin().await?;
        lock_action(&mut tx, key).await?;
        sqlx::query(&format!(
            "UPDATE {FLIGHTS} SET generation = CASE WHEN generation < 9223372036854775807 THEN generation + 1 ELSE generation END, \
                 artifact_digest = NULL, owner_id = NULL, lease_expires_at = NULL, updated_at = clock_timestamp() \
             WHERE action_key = $1 AND artifact_digest = $2"
        ))
        .bind(key.as_slice())
        .bind(artifact_digest)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn invalidate_artifact(&self, artifact_digest: &str) -> Result<u64, FlightError> {
        validate_artifact_digest(artifact_digest)?;
        let result = sqlx::query(&format!(
            "UPDATE {FLIGHTS} SET generation = CASE WHEN generation < 9223372036854775807 THEN generation + 1 ELSE generation END, \
                 artifact_digest = NULL, owner_id = NULL, lease_expires_at = NULL, updated_at = clock_timestamp() \
             WHERE artifact_digest = $1"
        ))
        .bind(artifact_digest)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Returns a stored action result only after ArtifactStore verifies it.
    ///
    /// The query transaction ends before object-store I/O begins.
    pub async fn lookup(
        &self,
        inputs: &ActionInputs,
        store: &ArtifactStore,
        access: &AuthorizedAccess,
    ) -> Result<Option<String>, FlightError> {
        let key = action_key(inputs)?;
        let digest = sqlx::query_scalar::<_, Option<String>>(&format!(
            "SELECT artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
        ))
        .bind(key.as_slice())
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        if let Some(digest) = digest {
            if let Err(error) = validate_artifact_digest(&digest) {
                self.invalidate_action_result(&key, &digest).await?;
                return Err(error);
            }
            let pin = match self
                .pin_scoped_exclusive_until_available(store, &digest, access)
                .await
            {
                Ok(pin) => pin,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(FlightError::ArtifactBusy);
                }
                Err(error) => {
                    if matches!(
                        error.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::NotFound
                    ) {
                        self.invalidate_action_result(&key, &digest).await?;
                    }
                    return Err(FlightError::ArtifactStore(error));
                }
            };
            match Self::verify_pin_off_runtime(pin).await {
                Ok(pin) => {
                    drop(pin);
                    Ok(Some(digest))
                }
                Err(error) => {
                    self.invalidate_action_result(&key, &digest).await?;
                    Err(FlightError::ArtifactStore(error))
                }
            }
        } else {
            Ok(None)
        }
    }
}

fn validate_artifact_digest(digest: &str) -> Result<(), FlightError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(FlightError::ArtifactStore(io::Error::new(
            io::ErrorKind::InvalidInput,
            "artifact digest must be 64 lowercase hexadecimal characters",
        )));
    }
    Ok(())
}

fn action_key(inputs: &ActionInputs) -> Result<[u8; 32], FlightError> {
    inputs.digest().ok_or(FlightError::InvalidActionInputs)
}

fn validate_id(value: &str, kind: &'static str) -> Result<(), FlightError> {
    if value.is_empty()
        || value.len() > MAX_ID_BYTES
        || !value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(FlightError::InvalidId { kind });
    }
    Ok(())
}

fn lease_millis(duration: Duration) -> Result<i64, FlightError> {
    if duration < MIN_LEASE || duration > MAX_LEASE {
        return Err(FlightError::InvalidLeaseDuration);
    }
    let millis = duration.as_millis();
    let rounded_millis = if duration.subsec_nanos().is_multiple_of(1_000_000) {
        millis
    } else {
        millis
            .checked_add(1)
            .ok_or(FlightError::InvalidLeaseDuration)?
    };
    i64::try_from(rounded_millis).map_err(|_| FlightError::InvalidLeaseDuration)
}

async fn lock_action(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: &[u8; 32],
) -> Result<(), FlightError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(encode($1, 'hex'), 0))")
        .bind(key.as_slice())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn invalidate_locked_lease(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &ActionLease,
) -> Result<bool, FlightError> {
    let result = sqlx::query(&format!(
        "UPDATE {FLIGHTS} SET generation = CASE WHEN generation < 9223372036854775807 THEN generation + 1 ELSE generation END, \
             owner_id = NULL, lease_expires_at = NULL, artifact_digest = NULL, updated_at = clock_timestamp() \
         WHERE action_key = $1 AND generation = $2 AND owner_id = $3 AND artifact_digest IS NULL"
    ))
    .bind(lease.action_key.as_slice())
    .bind(lease.generation)
    .bind(&lease.owner_id)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}
async fn invalidate_locked_result(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: &[u8; 32],
    generation: i64,
    artifact_digest: &str,
) -> Result<bool, FlightError> {
    let result = sqlx::query(&format!(
        "UPDATE {FLIGHTS} SET generation = CASE WHEN generation < 9223372036854775807 THEN generation + 1 ELSE generation END, \
             artifact_digest = NULL, owner_id = NULL, lease_expires_at = NULL, updated_at = clock_timestamp() \
         WHERE action_key = $1 AND generation = $2 AND artifact_digest = $3"
    ))
    .bind(key.as_slice())
    .bind(generation)
    .bind(artifact_digest)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn validate_publish_state(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &ActionLease,
    artifact_digest: &str,
) -> Result<Option<String>, FlightError> {
    let row = sqlx::query(&format!(
        "SELECT generation, owner_id, lease_expires_at, artifact_digest, \
                clock_timestamp() AS now \
         FROM {FLIGHTS} WHERE action_key = $1 FOR UPDATE"
    ))
    .bind(lease.action_key.as_slice())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(FlightError::ActionNotFound)?;
    let actual_generation: i64 = row.try_get("generation")?;
    if actual_generation != lease.generation {
        return Err(FlightError::StaleGeneration {
            action_key: lease.action_key,
            expected_generation: lease.generation,
            actual_generation,
        });
    }
    if actual_generation < 0 {
        return Err(FlightError::InvalidRecord);
    }
    if let Some(existing_digest) = row.try_get::<Option<String>, _>("artifact_digest")? {
        if existing_digest != artifact_digest {
            return Err(FlightError::ArtifactConflict {
                existing_digest,
                attempted_digest: artifact_digest.to_owned(),
            });
        }
        return Ok(Some(existing_digest));
    }
    let current_owner: Option<String> = row.try_get("owner_id")?;
    let lease_expires_at: Option<DateTime<Utc>> = row.try_get("lease_expires_at")?;
    let database_now: DateTime<Utc> = row.try_get("now")?;
    let lease_expires_at = lease_expires_at.ok_or(FlightError::LeaseLost)?;
    if current_owner.as_deref() != Some(lease.owner_id.as_str()) || lease_expires_at <= database_now
    {
        return Err(FlightError::LeaseLost);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::{ActionFlightLedger, ClaimResult, FLIGHTS, SUBSCRIBERS};
    use crate::artifacts::{
        ArtifactStore,
        access::{
            ArtifactAccessScope, AuthorizedAccess, encode_signed_binding, signed_scope_payload,
        },
        action_key::{ActionIdentity, ActionInputs},
    };
    use chrono::{DateTime, Utc};
    use ring::signature::KeyPair;
    use sqlx::postgres::PgPoolOptions;
    use std::{io, str::FromStr, sync::Arc, time::Duration};
    use tokio::sync::oneshot;
    use uuid::Uuid;

    const TEST_SIGNER_SEED: [u8; 32] = [7; 32];

    struct PgFixture {
        admin: sqlx::PgPool,
        pool: sqlx::PgPool,
        ledger: ActionFlightLedger,
        schema: String,
    }

    impl PgFixture {
        async fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let url = std::env::var("SCARLETT_PG_TEST_URL")?;
            let connect_options = sqlx::postgres::PgConnectOptions::from_str(&url)?;
            if !matches!(
                connect_options.get_host(),
                "127.0.0.1" | "localhost" | "::1"
            ) {
                return Err(io::Error::other(
                    "SCARLETT_PG_TEST_URL must point to a disposable loopback PostgreSQL instance",
                )
                .into());
            }
            let admin = PgPoolOptions::new()
                .max_connections(1)
                .connect(&url)
                .await?;
            let schema = format!("action_flight_{}", Uuid::new_v4().simple());
            sqlx::query(&format!("CREATE SCHEMA {schema}"))
                .execute(&admin)
                .await?;
            let options = sqlx::postgres::PgConnectOptions::from_str(&url)?
                .options([("search_path", schema.as_str())]);
            let pool = PgPoolOptions::new()
                .max_connections(3)
                .connect_with(options)
                .await?;
            let ledger = ActionFlightLedger::new(pool.clone());
            ledger.initialize().await?;
            Ok(Self {
                admin,
                pool,
                ledger,
                schema,
            })
        }

        async fn cleanup(self) -> Result<(), sqlx::Error> {
            self.pool.close().await;
            let result = sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
                .execute(&self.admin)
                .await
                .map(|_| ());
            self.admin.close().await;
            result
        }
    }

    fn test_store(root: &std::path::Path) -> io::Result<ArtifactStore> {
        let public_key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&TEST_SIGNER_SEED)
            .map_err(|_| io::Error::other("invalid test signing seed"))?
            .public_key()
            .as_ref()
            .to_vec();
        ArtifactStore::initialize_with_trusted_caller_authority(root, &public_key)
    }

    fn test_access(
        store: &ArtifactStore,
        tenant: &str,
        resource: &str,
    ) -> Result<AuthorizedAccess, Box<dyn std::error::Error>> {
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&TEST_SIGNER_SEED)
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let scope = ArtifactAccessScope::new(tenant, resource)?;
        let signature = private.sign(&signed_scope_payload(&scope));
        let envelope = encode_signed_binding(&scope, signature.as_ref())?;
        Ok(store.authorize_signed_binding(&envelope)?)
    }

    fn test_access_with_seed(
        store: &ArtifactStore,
        tenant: &str,
        resource: &str,
        seed: &[u8; 32],
    ) -> io::Result<AuthorizedAccess> {
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed)
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let scope = ArtifactAccessScope::new(tenant, resource)?;
        let signature = private.sign(&signed_scope_payload(&scope));
        let envelope = encode_signed_binding(&scope, signature.as_ref())?;
        store.authorize_signed_binding(&envelope)
    }

    fn test_inputs() -> ActionInputs {
        ActionInputs::new()
            .tenant(ActionIdentity::immutable("tenant"))
            .trust(ActionIdentity::immutable("trust"))
            .producer(ActionIdentity::immutable("producer"))
            .repository(ActionIdentity::absent())
            .base(ActionIdentity::absent())
            .candidate(ActionIdentity::absent())
            .lockfile(ActionIdentity::absent())
            .compiler(ActionIdentity::absent())
            .system_image(ActionIdentity::absent())
            .target(ActionIdentity::absent())
            .features(ActionIdentity::absent())
            .flags(ActionIdentity::absent())
            .environment(ActionIdentity::immutable("host"))
            .generator(ActionIdentity::immutable("generator"))
            .tests(ActionIdentity::immutable("tests"))
            .policy(ActionIdentity::immutable("policy"))
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn cancelling_unknown_subscriber_does_not_create_action_row()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let result = async {
            let inputs = test_inputs();
            assert!(
                !fixture
                    .ledger
                    .cancel_subscription(&inputs, "not-subscribed")
                    .await?
            );
            let key = inputs
                .digest()
                .ok_or_else(|| io::Error::other("test inputs lack a stable action key"))?;
            let exists = sqlx::query_scalar::<_, bool>(&format!(
                "SELECT EXISTS (SELECT 1 FROM {FLIGHTS} WHERE action_key = $1)"
            ))
            .bind(key.as_slice())
            .fetch_one(&fixture.pool)
            .await?;
            assert!(
                !exists,
                "cancelling unknown demand must not persist an action row"
            );
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn cancelling_one_subscriber_preserves_shared_work_and_other_subscribers()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let result = async {
            let inputs = test_inputs();
            let directory = tempfile::tempdir()?;
            let store = test_store(directory.path())?;
            let access = test_access(&store, "tenant-a", "repository-a")?;
            assert!(matches!(
                test_access_with_seed(&store, "tenant-a", "repository-a", &[8; 32]),
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied
            ));
            let cancelled = fixture
                .ledger
                .subscribe(&inputs, "cancelled-subscriber")
                .await?;
            let survivor_a = fixture
                .ledger
                .subscribe(&inputs, "surviving-subscriber-a")
                .await?;
            let survivor_b = fixture
                .ledger
                .subscribe(&inputs, "surviving-subscriber-b")
                .await?;
            assert!(cancelled.inserted());
            assert!(survivor_a.inserted());
            assert!(survivor_b.inserted());
            assert_eq!(survivor_b.subscriber_count(), 3);

            let (left, right) = tokio::join!(
                fixture
                    .ledger
                    .claim(&inputs, "worker-a", Duration::from_secs(30)),
                fixture
                    .ledger
                    .claim(&inputs, "worker-b", Duration::from_secs(30)),
            );
            let left = left?;
            let right = right?;
            let lease = match (left, right) {
                (ClaimResult::Acquired(lease), ClaimResult::Busy { generation, .. })
                | (ClaimResult::Busy { generation, .. }, ClaimResult::Acquired(lease))
                    if generation == lease.generation() =>
                {
                    lease
                }
                outcomes => {
                    return Err(io::Error::other(format!(
                        "expected one producer and one follower, got {outcomes:?}"
                    ))
                    .into());
                }
            };
            assert!(
                fixture
                    .ledger
                    .cancel_subscription(&inputs, "cancelled-subscriber")
                    .await?
            );
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 2);
            assert!(matches!(
                fixture.ledger.claim(&inputs, "second-worker", Duration::from_secs(30)).await?,
                ClaimResult::Busy { generation, .. } if generation == lease.generation()
            ));
            let duplicate = fixture
                .ledger
                .subscribe(&inputs, "surviving-subscriber-a")
                .await?;
            assert!(!duplicate.inserted());
            assert_eq!(duplicate.subscriber_count(), 2);

            let digest = store.put_scoped(&access, b"shared result")?;
            assert!(
                fixture
                    .ledger
                    .publish(&lease, &digest, &store, &access)
                    .await?
            );
            let other_access = test_access(&store, "tenant-b", "repository-a")?;
            let unauthorized = fixture.ledger.lookup(&inputs, &store, &other_access).await;
            assert!(matches!(
                unauthorized,
                Err(super::FlightError::ArtifactStore(error))
                    if error.kind() == io::ErrorKind::PermissionDenied
            ));
            let (result_a, result_b) = tokio::join!(
                fixture.ledger.lookup(&inputs, &store, &access),
                fixture.ledger.lookup(&inputs, &store, &access),
            );
            assert_eq!(result_a?.as_deref(), Some(digest.as_str()));
            assert_eq!(result_b?.as_deref(), Some(digest.as_str()));
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 2);
            assert!(
                fixture
                    .ledger
                    .cancel_subscription(&inputs, "surviving-subscriber-a")
                    .await?
            );
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 1);
            assert_eq!(
                fixture
                    .ledger
                    .lookup(&inputs, &store, &access)
                    .await?
                    .as_deref(),
                Some(digest.as_str())
            );
            assert!(
                fixture
                    .ledger
                    .cancel_subscription(&inputs, "surviving-subscriber-b")
                    .await?
            );
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 0);
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn concurrent_subscriber_admission_is_serialized_at_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let result = async {
            let inputs = test_inputs();
            let key = inputs.digest().ok_or_else(|| io::Error::other("test inputs lack a stable action key"))?;
            sqlx::query(&format!(
                "INSERT INTO {FLIGHTS} (action_key, generation) VALUES ($1, 0)"
            ))
            .bind(key.as_slice())
            .execute(&fixture.pool)
            .await?;
            sqlx::query(&format!(
                "INSERT INTO {SUBSCRIBERS} (action_key, subscriber_id) \
                 SELECT $1, 'subscriber-' || number::text FROM generate_series(0, 1022) AS numbers(number)"
            ))
            .bind(key.as_slice())
            .execute(&fixture.pool)
            .await?;
            let (first, second) = tokio::join!(
                fixture.ledger.subscribe(&inputs, "concurrent-subscriber-a"),
                fixture.ledger.subscribe(&inputs, "concurrent-subscriber-b"),
            );
            assert!(matches!(
                (first, second),
                (Ok(_), Err(super::FlightError::SubscriberLimit))
                    | (Err(super::FlightError::SubscriberLimit), Ok(_))
            ));
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 1024);
            assert!(matches!(
                fixture
                    .ledger
                    .subscribe(&inputs, "subscriber-over-limit")
                    .await,
                Err(super::FlightError::SubscriberLimit)
            ));
            assert!(
                !fixture
                    .ledger
                    .subscribe(&inputs, "subscriber-0")
                    .await?
                    .inserted()
            );
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 1024);
            assert!(
                fixture
                    .ledger
                    .cancel_subscription(&inputs, "subscriber-17")
                    .await?
            );
            assert!(
                fixture
                    .ledger
                    .subscribe(&inputs, "subscriber-over-limit")
                    .await?
                    .inserted()
            );
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 1024);
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn lost_leader_lease_is_reclaimed_and_old_generation_is_fenced()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let result = async {
            let inputs = test_inputs();
            let directory = tempfile::tempdir()?;
            let store = test_store(directory.path())?;
            let access = test_access(&store, "tenant-a", "repository-a")?;
            let cancelled = fixture.ledger.subscribe(&inputs, "cancelled-caller").await?;
            let surviving = fixture.ledger.subscribe(&inputs, "surviving-caller").await?;
            assert!(cancelled.inserted());
            assert!(surviving.inserted());
            assert!(fixture.ledger.cancel_subscription(&inputs, "cancelled-caller").await?);
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 1);
            let worker_ledger = fixture.ledger.clone();
            let worker_inputs = inputs.clone();
            let (sender, receiver) = oneshot::channel();
            let worker = tokio::spawn(async move {
                let outcome = worker_ledger
                    .claim(&worker_inputs, "lost-worker", Duration::from_secs(1))
                    .await
                    .map_err(|error| error.to_string());
                let lease = match outcome {
                    Ok(ClaimResult::Acquired(lease)) => lease,
                    Ok(other) => {
                        let _ = sender.send(Err(format!("expected first lease, got {other:?}")));
                        return;
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        return;
                    }
                };
                let _ = sender.send(Ok(lease));
                std::future::pending::<()>().await;
            });
            let lost_lease = receiver
                .await
                .map_err(io::Error::other)?
                .map_err(io::Error::other)?;
            worker.abort();
            match worker.await {
                Err(error) if error.is_cancelled() => {}
                outcome => return Err(io::Error::other(format!("expected cancelled lost leader, got {outcome:?}")).into()),
            }
            assert!(matches!(
                fixture.ledger.claim(&inputs, "premature-replacement", Duration::from_secs(1)).await?,
                ClaimResult::Busy { generation, .. } if generation == lost_lease.generation()
            ));

            let replacement = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match fixture
                        .ledger
                        .claim(&inputs, "replacement-worker", Duration::from_secs(30))
                        .await
                        .map_err(|error| io::Error::other(error.to_string()))?
                    {
                        ClaimResult::Acquired(lease) => break Ok(lease),
                        ClaimResult::Busy { generation, .. } if generation == lost_lease.generation() => {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        other => break Err(io::Error::other(format!("unexpected reclaim result: {other:?}"))),
                    }
                }
            })
            .await
            .map_err(|_| io::Error::other("lost leader lease was not reclaimed"))??;
            assert_eq!(replacement.generation(), lost_lease.generation() + 1);
            assert_eq!(fixture.ledger.subscriber_count(&inputs).await?, 1);

            let stale_digest = store.put_scoped(&access, b"stale leader output")?;
            let other_access = test_access(&store, "tenant-b", "repository-a")?;
            assert!(matches!(
                fixture.ledger.publish(&replacement, &stale_digest, &store, &other_access).await,
                Err(super::FlightError::ArtifactStore(error))
                    if error.kind() == io::ErrorKind::PermissionDenied
            ));
            assert!(matches!(
                fixture.ledger.publish(&lost_lease, &stale_digest, &store, &access).await,
                Err(super::FlightError::StaleGeneration {
                    expected_generation,
                    actual_generation,
                    ..
                }) if expected_generation == lost_lease.generation() && actual_generation == replacement.generation()
            ));
            let replacement_digest = store.put_scoped(&access, b"replacement leader output")?;
            assert!(fixture.ledger.publish(&replacement, &replacement_digest, &store, &access).await?);
            assert!(matches!(
                fixture.ledger.claim(&inputs, "post-publication-worker", Duration::from_secs(1)).await?,
                ClaimResult::Published { artifact_digest } if artifact_digest == replacement_digest
            ));
            assert_eq!(
                fixture.ledger.lookup(&inputs, &store, &access).await?.as_deref(),
                Some(replacement_digest.as_str())
            );
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    fn one_blocking_thread_makes_progress_for_contended_same_shard_publications()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_all()
            .build()?;
        let result = runtime.block_on(async {
            let fixture = PgFixture::new().await?;
            let result = async {
                let inputs = test_inputs().candidate(ActionIdentity::immutable("same-key-holder"));
                let other_inputs =
                    test_inputs().candidate(ActionIdentity::immutable("same-shard-contender"));
                let directory = tempfile::tempdir()?;
                let store = test_store(directory.path())?;
                let access = test_access(&store, "tenant-a", "repository-a")?;
                let first_lease = match fixture
                    .ledger
                    .claim(&inputs, "first-worker", Duration::from_secs(30))
                    .await?
                {
                    ClaimResult::Acquired(lease) => lease,
                    other => {
                        return Err(io::Error::other(format!(
                            "expected first lease, got {other:?}"
                        ))
                        .into());
                    }
                };
                let other_lease = match fixture
                    .ledger
                    .claim(&other_inputs, "other-worker", Duration::from_secs(30))
                    .await?
                {
                    ClaimResult::Acquired(lease) => lease,
                    other => {
                        return Err(io::Error::other(format!(
                            "expected other lease, got {other:?}"
                        ))
                        .into());
                    }
                };
                let first_digest = store.put_scoped(&access, b"first same-shard artifact")?;
                let other_bytes = (0..100_000)
                    .find_map(|index| {
                        let bytes = format!("other same-shard artifact {index}").into_bytes();
                        (blake3::hash(&bytes).to_hex().as_str()[..2] == first_digest[..2])
                            .then_some(bytes)
                    })
                    .ok_or_else(|| io::Error::other("could not find same-shard artifact"))?;
                let other_digest = store.put_scoped(&access, &other_bytes)?;
                let first_ledger = fixture.ledger.clone();
                let first_lease_for_publish = first_lease.clone();
                let first_digest_for_publish = first_digest.clone();
                let first_store = ArtifactStore {
                    root: store.root.clone(),
                    remote: store.remote.clone(),
                    #[cfg(unix)]
                    root_dir: Arc::clone(&store.root_dir),
                };
                let first_access = access.clone();
                let (entered, entered_rx) = oneshot::channel();
                let (release, release_rx) = oneshot::channel();
                let first = tokio::spawn(async move {
                    first_ledger
                        .publish_inner(
                            &first_lease_for_publish,
                            &first_digest_for_publish,
                            &first_store,
                            &first_access,
                            move || async move {
                                let _ = entered.send(());
                                let _ = release_rx.await;
                                Ok(())
                            },
                        )
                        .await
                });
                tokio::time::timeout(Duration::from_secs(2), entered_rx).await??;
                let same_ledger = fixture.ledger.clone();
                let same_store = ArtifactStore {
                    root: store.root.clone(),
                    remote: store.remote.clone(),
                    #[cfg(unix)]
                    root_dir: Arc::clone(&store.root_dir),
                };
                let same_access = access.clone();
                let same_lease = first_lease.clone();
                let same_digest = first_digest.clone();
                let same = tokio::spawn(async move {
                    same_ledger
                        .publish(&same_lease, &same_digest, &same_store, &same_access)
                        .await
                });
                let (other_blocked, mut other_blocked_rx) = tokio::sync::mpsc::channel(1);
                let other_ledger = fixture.ledger.clone().with_blocked_observer(other_blocked);
                let other_store = ArtifactStore {
                    root: store.root.clone(),
                    remote: store.remote.clone(),
                    #[cfg(unix)]
                    root_dir: Arc::clone(&store.root_dir),
                };
                let other_access = access.clone();
                let other_lease = other_lease.clone();
                let other_digest = other_digest.clone();
                let other = tokio::spawn(async move {
                    other_ledger
                        .publish(&other_lease, &other_digest, &other_store, &other_access)
                        .await
                });
                let contention_observed =
                    tokio::time::timeout(Duration::from_secs(2), other_blocked_rx.recv()).await;
                if !matches!(contention_observed, Ok(Some(()))) {
                    first.abort();
                    same.abort();
                    other.abort();
                    drop(release);
                    let _ = tokio::time::timeout(Duration::from_secs(2), first).await;
                    let _ = tokio::time::timeout(Duration::from_secs(2), same).await;
                    let _ = tokio::time::timeout(Duration::from_secs(2), other).await;
                    return Err(io::Error::other(format!(
                        "same-shard contention was not observed: {contention_observed:?}"
                    ))
                    .into());
                }
                release
                    .send(())
                    .map_err(|_| io::Error::other("first publication stopped"))?;
                assert!(tokio::time::timeout(Duration::from_secs(10), first).await???);
                assert!(!tokio::time::timeout(Duration::from_secs(10), same).await???);
                assert!(tokio::time::timeout(Duration::from_secs(10), other).await???);
                Ok::<(), Box<dyn std::error::Error>>(())
            }
            .await;
            let cleanup = fixture.cleanup().await;
            match (result, cleanup) {
                (Ok(()), Ok(())) => Ok(()),
                (Err(error), Ok(())) => Err(error),
                (Ok(()), Err(error)) => Err(error.into()),
                (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                    "test failed ({error}); schema cleanup failed ({cleanup})"
                ))
                .into()),
            }
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
        result
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn cancelled_publication_releases_database_and_artifact_locks()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let result = async {
            let inputs =
                test_inputs().candidate(ActionIdentity::immutable("cancelled-publication"));
            let directory = tempfile::tempdir()?;
            let store = test_store(directory.path())?;
            let access = test_access(&store, "tenant-a", "repository-a")?;
            let lease = match fixture
                .ledger
                .claim(&inputs, "cancel-worker", Duration::from_secs(30))
                .await?
            {
                ClaimResult::Acquired(lease) => lease,
                other => {
                    return Err(io::Error::other(format!("expected lease, got {other:?}")).into());
                }
            };
            let digest = store.put_scoped(&access, b"cancelled publication")?;
            let worker_ledger = fixture.ledger.clone();
            let worker_lease = lease.clone();
            let worker_digest = digest.clone();
            let worker_store = ArtifactStore {
                root: store.root.clone(),
                remote: store.remote.clone(),
                #[cfg(unix)]
                root_dir: Arc::clone(&store.root_dir),
            };
            let worker_access = access.clone();
            let (entered, entered_rx) = oneshot::channel();
            let worker = tokio::spawn(async move {
                worker_ledger
                    .publish_inner(
                        &worker_lease,
                        &worker_digest,
                        &worker_store,
                        &worker_access,
                        move || async move {
                            let _ = entered.send(());
                            std::future::pending::<io::Result<()>>().await
                        },
                    )
                    .await
            });
            entered_rx.await?;
            worker.abort();
            match worker.await {
                Err(error) if error.is_cancelled() => {}
                outcome => {
                    return Err(io::Error::other(format!(
                        "expected cancelled publication, got {outcome:?}"
                    ))
                    .into());
                }
            }

            assert!(
                fixture
                    .ledger
                    .publish(&lease, &digest, &store, &access)
                    .await?
            );
            assert_eq!(store.put_scoped(&access, b"cancelled publication")?, digest);
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn busy_duplicate_publication_and_lookup_preserve_existing_result()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let result = async {
            let inputs = test_inputs().candidate(ActionIdentity::immutable("busy-existing"));
            let directory = tempfile::tempdir()?;
            let store = test_store(directory.path())?;
            let access = test_access(&store, "tenant-a", "repository-a")?;
            let lease = match fixture
                .ledger
                .claim(&inputs, "busy-worker", Duration::from_secs(30))
                .await?
            {
                ClaimResult::Acquired(lease) => lease,
                other => {
                    return Err(io::Error::other(format!("expected lease, got {other:?}")).into());
                }
            };
            let digest = store.put_scoped(&access, b"existing result remains present")?;
            assert!(
                fixture
                    .ledger
                    .publish(&lease, &digest, &store, &access)
                    .await?
            );

            let pinned = store.pin_scoped_authorized(&digest, &access, true)?;
            let query = tokio::time::timeout(Duration::from_secs(13), async {
                tokio::join!(
                    fixture.ledger.publish(&lease, &digest, &store, &access),
                    fixture.ledger.lookup(&inputs, &store, &access),
                )
            })
            .await
            .map_err(|_| {
                io::Error::other("busy duplicate/lookup operation exceeded the retry deadline")
            })?;
            let (publish, lookup) = query;
            assert!(matches!(publish, Err(super::FlightError::ArtifactBusy)));
            assert!(matches!(lookup, Err(super::FlightError::ArtifactBusy)));
            drop(pinned);

            assert!(matches!(
                fixture.ledger.claim(&inputs, "observer", Duration::from_secs(30)).await?,
                ClaimResult::Published { ref artifact_digest } if artifact_digest == &digest
            ));
            assert_eq!(
                fixture
                    .ledger
                    .lookup(&inputs, &store, &access)
                    .await?
                    .as_deref(),
                Some(digest.as_str())
            );
            assert_eq!(
                store.get_scoped(&digest, &access)?,
                b"existing result remains present"
            );
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn publication_pin_failure_is_not_visible_and_invalidates_only_its_generation()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store, "tenant-a", "repository-a")?;
        let unrelated_key = [9_u8; 32];
        let unrelated_digest = blake3::hash(b"unrelated result").to_hex().to_string();
        let result = async {
            sqlx::query(&format!(
                "INSERT INTO {FLIGHTS} (action_key, generation, artifact_digest) VALUES ($1, 7, $2)"
            ))
            .bind(unrelated_key.as_slice())
            .bind(&unrelated_digest)
            .execute(&fixture.pool)
            .await?;
            let inputs = test_inputs().candidate(ActionIdentity::immutable("new-result"));
            let lease = match fixture
                .ledger
                .claim(&inputs, "new-worker", Duration::from_secs(30))
                .await?
            {
                ClaimResult::Acquired(lease) => lease,
                other => {
                    return Err(io::Error::other(format!("expected lease, got {other:?}")).into());
                }
            };
            let digest = store.put_scoped(&access, b"new publication")?;
            let object_path = store.object_path(&digest);
            let key = inputs.digest().ok_or_else(|| io::Error::other("missing action key"))?;
            let pool = fixture.pool.clone();
            let key_for_check = key;
            let error = fixture
                .ledger
                .publish_inner(&lease, &digest, &store, &access, || async move {
                    std::fs::write(&object_path, b"changed during publication")?;
                    let visible = sqlx::query_scalar::<_, Option<String>>(&format!(
                        "SELECT artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
                    ))
                    .bind(key_for_check.as_slice())
                    .fetch_optional(&pool)
                    .await
                    .map_err(io::Error::other)?
                    .flatten();
                    if visible.is_some() {
                        return Err(io::Error::other("uncommitted result was externally visible"));
                    }
                    Ok(())
                })
                .await
                .err()
                .ok_or_else(|| io::Error::other("changed artifact was published"))?;
            assert!(matches!(&error, super::FlightError::ArtifactStore(error)
                if error.kind() == io::ErrorKind::InvalidData));
            let row = sqlx::query(&format!(
                "SELECT generation, owner_id, artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind(key.as_slice())
            .fetch_one(&fixture.pool)
            .await?;
            assert_eq!(
                sqlx::Row::try_get::<i64, _>(&row, "generation")?,
                lease.generation() + 1
            );
            assert_eq!(
                sqlx::Row::try_get::<Option<String>, _>(&row, "owner_id")?,
                None
            );
            assert_eq!(
                sqlx::Row::try_get::<Option<String>, _>(&row, "artifact_digest")?,
                None
            );
            let unrelated_row = sqlx::query(&format!(
                "SELECT generation, artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind(unrelated_key.as_slice())
            .fetch_one(&fixture.pool)
            .await?;
            assert_eq!(
                sqlx::Row::try_get::<i64, _>(&unrelated_row, "generation")?,
                7
            );
            assert_eq!(
                sqlx::Row::try_get::<Option<String>, _>(&unrelated_row, "artifact_digest")?,
                Some(unrelated_digest.clone())
            );

            let existing_inputs =
                test_inputs().candidate(ActionIdentity::immutable("existing-result"));
            let existing_lease = match fixture
                .ledger
                .claim(&existing_inputs, "existing-worker", Duration::from_secs(30))
                .await?
            {
                ClaimResult::Acquired(lease) => lease,
                other => return Err(io::Error::other(format!("expected existing lease, got {other:?}")).into()),
            };
            let existing_digest = store.put_scoped(&access, b"existing publication")?;
            assert!(fixture
                .ledger
                .publish(&existing_lease, &existing_digest, &store, &access)
                .await?);
            let existing_key = existing_inputs
                .digest()
                .ok_or_else(|| io::Error::other("missing existing action key"))?;
            let published_row = sqlx::query(&format!(
                "SELECT artifact_digest, owner_id, lease_expires_at FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind(existing_key.as_slice())
            .fetch_one(&fixture.pool)
            .await?;
            assert_eq!(
                sqlx::Row::try_get::<Option<String>, _>(&published_row, "artifact_digest")?,
                Some(existing_digest.clone())
            );
            assert_eq!(
                sqlx::Row::try_get::<Option<String>, _>(&published_row, "owner_id")?,
                None
            );
            assert_eq!(
                sqlx::Row::try_get::<Option<DateTime<Utc>>, _>(&published_row, "lease_expires_at")?,
                None
            );
            let existing_object = store.object_path(&existing_digest);
            let error = fixture
                .ledger
                .publish_inner(&existing_lease, &existing_digest, &store, &access, || async {
                    std::fs::write(&existing_object, b"changed after publication")
                })
                .await
                .err()
                .ok_or_else(|| io::Error::other("changed existing artifact was accepted"))?;
            assert!(matches!(&error, super::FlightError::ArtifactStore(error)
                if error.kind() == io::ErrorKind::InvalidData));
            let row = sqlx::query(&format!(
                "SELECT generation, artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind(existing_key.as_slice())
            .fetch_one(&fixture.pool)
            .await?;
            assert_eq!(
                sqlx::Row::try_get::<i64, _>(&row, "generation")?,
                existing_lease.generation() + 1
            );
            assert_eq!(
                sqlx::Row::try_get::<Option<String>, _>(&row, "artifact_digest")?,
                None
            );
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn corrupted_published_result_is_quarantined_and_generation_can_reclaim()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let ledger = &fixture.ledger;
        let directory = tempfile::tempdir()?;
        let store = test_store(directory.path())?;
        let access = test_access(&store, "tenant-a", "repository-a")?;
        let outcome = async {
            ledger.initialize().await?;
            let inputs = ActionInputs::new()
                .tenant(ActionIdentity::immutable("tenant"))
                .trust(ActionIdentity::immutable("trust"))
                .producer(ActionIdentity::immutable("producer"))
                .repository(ActionIdentity::absent())
                .base(ActionIdentity::absent())
                .candidate(ActionIdentity::absent())
                .lockfile(ActionIdentity::absent())
                .compiler(ActionIdentity::absent())
                .system_image(ActionIdentity::absent())
                .target(ActionIdentity::absent())
                .features(ActionIdentity::absent())
                .flags(ActionIdentity::absent())
                .environment(ActionIdentity::immutable("host"))
                .generator(ActionIdentity::immutable("generator"))
                .tests(ActionIdentity::immutable("tests"))
                .policy(ActionIdentity::immutable("policy"));
            let lease = match ledger
                .claim(&inputs, "worker", Duration::from_secs(30))
                .await?
            {
                ClaimResult::Acquired(lease) => lease,
                other => {
                    return Err(io::Error::other(format!(
                        "expected acquired lease, got {other:?}"
                    ))
                    .into());
                }
            };
            let digest = store.put_scoped(&access, b"verified flight output")?;
            assert!(ledger.publish(&lease, &digest, &store, &access).await?);
            std::fs::remove_file(store.object_path(&digest))?;
            std::fs::write(store.object_path(&digest), b"mutated flight output")?;
            let quarantine_path = directory
                .path()
                .join("quarantine/objects")
                .join(&digest[..2])
                .join(&digest);
            assert!(ledger.lookup(&inputs, &store, &access).await.is_err());
            assert_eq!(std::fs::read(quarantine_path)?, b"mutated flight output");
            assert!(ledger.lookup(&inputs, &store, &access).await?.is_none());
            match ledger
                .claim(&inputs, "replacement-worker", Duration::from_secs(30))
                .await?
            {
                ClaimResult::Acquired(replacement) => {
                    assert_eq!(replacement.generation(), lease.generation() + 2)
                }
                other => {
                    return Err(io::Error::other(format!(
                        "expected reclaim after invalidation, got {other:?}"
                    ))
                    .into());
                }
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (outcome, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn invalidating_a_quarantined_digest_clears_dependent_action_results()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = PgFixture::new().await?;
        let ledger = &fixture.ledger;
        let pool = &fixture.pool;
        let result = async {
            let digest = blake3::hash(b"dependent result").to_hex().to_string();
            sqlx::query(&format!(
                "INSERT INTO {FLIGHTS} (action_key, generation, artifact_digest) VALUES ($1, 1, $2)"
            ))
            .bind([7_u8; 32].as_slice())
            .bind(&digest)
            .execute(pool)
            .await?;

            assert_eq!(ledger.invalidate_artifact(&digest).await?, 1);
            let row = sqlx::query(&format!(
                "SELECT generation, artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind([7_u8; 32].as_slice())
            .fetch_one(pool)
            .await?;
            let generation: i64 = sqlx::Row::try_get(&row, "generation")?;
            let cleared: Option<String> = sqlx::Row::try_get(&row, "artifact_digest")?;
            assert_eq!(generation, 2);
            assert_eq!(cleared, None);
            assert_eq!(ledger.invalidate_artifact(&digest).await?, 0);
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        let cleanup = fixture.cleanup().await;
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
                "test failed ({error}); schema cleanup failed ({cleanup})"
            ))
            .into()),
        }
    }
}

async fn subscriber_count_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: &[u8; 32],
) -> Result<i64, FlightError> {
    Ok(sqlx::query_scalar::<_, i64>(&format!(
        "SELECT count(*) FROM {SUBSCRIBERS} WHERE action_key = $1"
    ))
    .bind(key.as_slice())
    .fetch_one(&mut **tx)
    .await?)
}
