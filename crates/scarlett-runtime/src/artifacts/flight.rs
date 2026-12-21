//! Durable, PostgreSQL-coordinated single-flight work for immutable actions.
//!
//! Stable subscriber IDs let callers cancel their own demand without erasing
//! another caller's interest. Claims use monotonically increasing generations
//! so a worker that resumes after lease takeover cannot publish stale output.
//! Artifact-store verification and all other object I/O happen outside database
//! transactions.

use std::{io, time::Duration};

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};

use super::{ArtifactStore, action_key::ActionInputs};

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
}

impl ActionFlightLedger {
    /// Creates a ledger using this pool's connection configuration.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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
        let inserted = sqlx::query(&format!(
            "INSERT INTO {SUBSCRIBERS} (action_key, subscriber_id) VALUES ($1, $2) ON CONFLICT DO NOTHING RETURNING true"
        ))
        .bind(key.as_slice())
        .bind(subscriber_id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        let count = subscriber_count_in_tx(&mut tx, &key).await?;
        if count > MAX_SUBSCRIBERS {
            return Err(FlightError::SubscriberLimit);
        }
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

    /// Publishes a verified immutable object if this exact lease is still live.
    ///
    /// Store verification intentionally completes before starting the database
    /// transaction. The row update is fenced by action key, generation, owner,
    /// and database-clock lease expiry. A stale generation always gets the
    /// typed [`FlightError::StaleGeneration`] rejection, even after publication.
    pub async fn publish(
        &self,
        lease: &ActionLease,
        artifact_digest: &str,
        store: &ArtifactStore,
    ) -> Result<bool, FlightError> {
        validate_artifact_digest(artifact_digest)?;
        let mut verified_pin = match store.pin(artifact_digest) {
            Ok(pin) => pin,
            Err(error) => {
                if matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) {
                    self.invalidate_lease(lease).await?;
                }
                return Err(FlightError::ArtifactStore(error));
            }
        };
        let mut tx = self.pool.begin().await?;
        lock_action(&mut tx, &lease.action_key).await?;
        let row = sqlx::query(&format!(
            "SELECT generation, owner_id, lease_expires_at, artifact_digest, \
                    clock_timestamp() AS now \
             FROM {FLIGHTS} WHERE action_key = $1 FOR UPDATE"
        ))
        .bind(lease.action_key.as_slice())
        .fetch_optional(&mut *tx)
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
            tx.commit().await?;
            match verified_pin.finish() {
                Ok(_) => return Ok(false),
                Err(error) => {
                    self.invalidate_action_result(&lease.action_key, artifact_digest).await?;
                    return Err(FlightError::ArtifactStore(error));
                }
            }
        }
        let current_owner: Option<String> = row.try_get("owner_id")?;
        let lease_expires_at: Option<DateTime<Utc>> = row.try_get("lease_expires_at")?;
        let database_now: DateTime<Utc> = row.try_get("now")?;
        if current_owner.as_deref() != Some(lease.owner_id.as_str())
            || !lease_expires_at.is_some_and(|expires_at| expires_at > database_now)
        {
            return Err(FlightError::LeaseLost);
        }
        if let Err(error) = verified_pin.verify() {
            tx.rollback().await?;
            self.invalidate_lease(lease).await?;
            return Err(FlightError::ArtifactStore(error));
        }
        let accepted = sqlx::query(&format!(
            "UPDATE {FLIGHTS} \
             SET artifact_digest = $4, owner_id = NULL, lease_expires_at = NULL, \
                 updated_at = clock_timestamp() \
             WHERE action_key = $1 AND generation = $2 AND owner_id = $3 \
               AND artifact_digest IS NULL AND lease_expires_at > clock_timestamp() \
             RETURNING true"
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
        if let Err(error) = verified_pin.finish() {
            self.invalidate_action_result(&lease.action_key, artifact_digest).await?;
            return Err(FlightError::ArtifactStore(error));
        }
        Ok(true)
    }

    async fn invalidate_lease(&self, lease: &ActionLease) -> Result<(), FlightError> {
        sqlx::query(&format!(
            "UPDATE {FLIGHTS} SET generation = CASE WHEN generation < 9223372036854775807 THEN generation + 1 ELSE generation END, \
                 owner_id = NULL, lease_expires_at = NULL, artifact_digest = NULL, updated_at = clock_timestamp() \
             WHERE action_key = $1 AND generation = $2 AND owner_id = $3"
        ))
        .bind(lease.action_key.as_slice())
        .bind(lease.generation)
        .bind(&lease.owner_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn invalidate_action_result(
        &self,
        key: &[u8; 32],
        artifact_digest: &str,
    ) -> Result<(), FlightError> {
        sqlx::query(&format!(
            "UPDATE {FLIGHTS} SET generation = CASE WHEN generation < 9223372036854775807 THEN generation + 1 ELSE generation END, \
                 artifact_digest = NULL, owner_id = NULL, lease_expires_at = NULL, updated_at = clock_timestamp() \
             WHERE action_key = $1 AND artifact_digest = $2"
        ))
        .bind(key.as_slice())
        .bind(artifact_digest)
        .execute(&self.pool)
        .await?;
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
            match store.pin(&digest) {
                Ok(pin) => match pin.finish() {
                    Ok(_) => Ok(Some(digest)),
                    Err(error) => {
                        self.invalidate_action_result(&key, &digest).await?;
                        Err(FlightError::ArtifactStore(error))
                    }
                },
                Err(error) => {
                    if matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) {
                        self.invalidate_action_result(&key, &digest).await?;
                    }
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
    let rounded_millis = if duration.subsec_nanos() % 1_000_000 == 0 {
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

#[cfg(test)]
mod tests {
    use super::{ActionFlightLedger, ClaimResult, FLIGHTS};
    use crate::artifacts::{
        action_key::{ActionIdentity, ActionInputs},
        ArtifactStore,
    };
    use sqlx::postgres::PgPoolOptions;
    use std::{io, str::FromStr, time::Duration};

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn corrupted_published_result_is_quarantined_and_generation_can_reclaim() -> Result<(), Box<dyn std::error::Error>> {
        let url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let schema = format!("artifact_pin_lifecycle_{}", std::process::id());
        let admin = PgPoolOptions::new().max_connections(1).connect(&url).await?;
        sqlx::query(&format!("CREATE SCHEMA {schema}")).execute(&admin).await?;
        let options = sqlx::postgres::PgConnectOptions::from_str(&url)?
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new().max_connections(1).connect_with(options).await?;
        let ledger = ActionFlightLedger::new(pool.clone());
        let directory = tempfile::tempdir()?;
        let store = ArtifactStore::open(directory.path())?;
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
            let lease = match ledger.claim(&inputs, "worker", Duration::from_secs(30)).await? {
                ClaimResult::Acquired(lease) => lease,
                other => return Err(io::Error::other(format!("expected acquired lease, got {other:?}")).into()),
            };
            let digest = store.put(b"verified flight output")?;
            assert!(ledger.publish(&lease, &digest, &store).await?);
            std::fs::remove_file(store.object_path(&digest))?;
            std::fs::write(store.object_path(&digest), b"mutated flight output")?;
            let quarantine_path = directory
                .path()
                .join("quarantine/objects")
                .join(&digest[..2])
                .join(&digest);
            assert!(ledger.lookup(&inputs, &store).await.is_err());
            assert_eq!(std::fs::read(quarantine_path)?, b"mutated flight output");
            assert!(ledger.lookup(&inputs, &store).await?.is_none());
            match ledger.claim(&inputs, "replacement-worker", Duration::from_secs(30)).await? {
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
        pool.close().await;
        sqlx::query(&format!("DROP SCHEMA {schema} CASCADE")).execute(&admin).await?;
        admin.close().await;
        outcome
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn invalidating_a_quarantined_digest_clears_dependent_action_results() -> Result<(), Box<dyn std::error::Error>> {
        let url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let schema = format!("artifact_pin_{}", std::process::id());
        let admin = PgPoolOptions::new().max_connections(1).connect(&url).await?;
        sqlx::query(&format!("CREATE SCHEMA {schema}")).execute(&admin).await?;
        let options = sqlx::postgres::PgConnectOptions::from_str(&url)?
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new().max_connections(1).connect_with(options).await?;
        let ledger = ActionFlightLedger::new(pool.clone());
        let result = async {
            ledger.initialize().await?;
            let digest = blake3::hash(b"dependent result").to_hex().to_string();
            sqlx::query(&format!(
                "INSERT INTO {FLIGHTS} (action_key, generation, artifact_digest) VALUES ($1, 1, $2)"
            ))
            .bind([7_u8; 32].as_slice())
            .bind(&digest)
            .execute(&pool)
            .await?;

            assert_eq!(ledger.invalidate_artifact(&digest).await?, 1);
            let row = sqlx::query(&format!(
                "SELECT generation, artifact_digest FROM {FLIGHTS} WHERE action_key = $1"
            ))
            .bind([7_u8; 32].as_slice())
            .fetch_one(&pool)
            .await?;
            let generation: i64 = sqlx::Row::try_get(&row, "generation")?;
            let cleared: Option<String> = sqlx::Row::try_get(&row, "artifact_digest")?;
            assert_eq!(generation, 2);
            assert_eq!(cleared, None);
            assert_eq!(ledger.invalidate_artifact(&digest).await?, 0);
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        pool.close().await;
        sqlx::query(&format!("DROP SCHEMA {schema} CASCADE")).execute(&admin).await?;
        admin.close().await;
        result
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
