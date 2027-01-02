use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};
use tokio::sync::watch;
use uuid::Uuid;

const AWAKEABLE_ID_PREFIX: &str = "prom_1_";
const AWAKEABLE_RAW_LEN: usize = 20;
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(250);
const WAIT_MAX_ATTEMPTS: u32 = 10000;
const URL_SAFE: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub const FLOW_AWAKEABLES_DDL: &str = "
CREATE SCHEMA IF NOT EXISTS flow;
CREATE TABLE IF NOT EXISTS flow.awakeables (
    id text PRIMARY KEY,
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'resolved', 'rejected')),
    value jsonb,
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK (
        (state = 'pending' AND value IS NULL AND error IS NULL) OR
        (state = 'resolved' AND value IS NOT NULL AND error IS NULL) OR
        (state = 'rejected' AND value IS NULL AND error IS NOT NULL)
    )
);
";

pub const FLOW_PROMISES_DDL: &str = "
CREATE SCHEMA IF NOT EXISTS flow;
CREATE TABLE IF NOT EXISTS flow.promises (
    id text PRIMARY KEY,
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'resolved', 'rejected')),
    value jsonb,
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK (
        (state = 'pending' AND value IS NULL AND error IS NULL) OR
        (state = 'resolved' AND value IS NOT NULL AND error IS NULL) OR
        (state = 'rejected' AND value IS NULL AND error IS NOT NULL)
    )
);
";

const AWAKEABLE_SELECT_SQL: &str = "SELECT state, value, error FROM flow.awakeables WHERE id = $1";
const PROMISE_SELECT_SQL: &str = "SELECT state, value, error FROM flow.promises WHERE id = $1";
const AWAKEABLE_INSERT_SQL: &str = "
INSERT INTO flow.awakeables (id, state, value, error)
VALUES ($1, $2, $3, $4)
";
const PROMISE_INSERT_SQL: &str = "
INSERT INTO flow.promises (id, state, value, error)
VALUES ($1, $2, $3, $4)
";
const AWAKEABLE_UPDATE_SQL: &str = "
UPDATE flow.awakeables
SET state = $2, value = $3, error = $4, updated_at = clock_timestamp()
WHERE id = $1 AND state = 'pending'
";
const PROMISE_UPDATE_SQL: &str = "
UPDATE flow.promises
SET state = $2, value = $3, error = $4, updated_at = clock_timestamp()
WHERE id = $1 AND state = 'pending'
";
const AWAKEABLE_CREATE_SQL: &str = "
INSERT INTO flow.awakeables (id) VALUES ($1) ON CONFLICT DO NOTHING
";
const PROMISE_CREATE_SQL: &str = "
INSERT INTO flow.promises (id) VALUES ($1) ON CONFLICT DO NOTHING
";
const COMPLETE_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AwakeableId {
    pub run_id: Uuid,
    pub entry_index: u32,
}

impl AwakeableId {
    pub const fn new(run_id: Uuid, entry_index: u32) -> Self {
        Self {
            run_id,
            entry_index,
        }
    }

    pub const fn into_inner(self) -> (Uuid, u32) {
        (self.run_id, self.entry_index)
    }

    pub fn encode(self) -> String {
        let mut array = [0u8; AWAKEABLE_RAW_LEN];
        array[..16].copy_from_slice(self.run_id.as_bytes());
        array[16..].copy_from_slice(&self.entry_index.to_be_bytes());
        format!("{AWAKEABLE_ID_PREFIX}{}", URL_SAFE.encode(array))
    }

    pub fn decode(input: &str) -> Result<Self, AwakeableIdError> {
        let encoded = input
            .strip_prefix(AWAKEABLE_ID_PREFIX)
            .ok_or(AwakeableIdError::InvalidPrefix)?;
        let raw = URL_SAFE.decode(encoded)?;
        if raw.len() != AWAKEABLE_RAW_LEN {
            return Err(AwakeableIdError::Length);
        }
        let run_id_bytes = match raw.get(..16) {
            Some(bytes) => bytes,
            None => return Err(AwakeableIdError::Length),
        };
        let run_id = Uuid::from_slice(run_id_bytes)?;
        let entry_bytes = match raw.get(16..20) {
            Some(bytes) => bytes,
            None => return Err(AwakeableIdError::Length),
        };
        let entry_array: [u8; 4] = match entry_bytes.try_into() {
            Ok(array) => array,
            Err(_) => return Err(AwakeableIdError::Length),
        };
        Ok(Self {
            run_id,
            entry_index: u32::from_be_bytes(entry_array),
        })
    }
}

impl fmt::Display for AwakeableId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        assert!(self.entry_index < u32::MAX);
        formatter.write_str(&self.encode())
    }
}

impl FromStr for AwakeableId {
    type Err = AwakeableIdError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Self::decode(input)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AwakeableIdError {
    #[error("invalid awakeable id prefix")]
    InvalidPrefix,
    #[error("invalid awakeable id encoding: {0}")]
    Encoding(#[from] base64::DecodeError),
    #[error("invalid awakeable id length")]
    Length,
    #[error("invalid awakeable run id: {0}")]
    RunId(#[from] uuid::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Resolved(Value),
    Rejected(String),
}

impl PromiseState {
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }

    pub fn is_terminal(&self) -> bool {
        !self.is_pending()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PromiseError {
    #[error("promise {0} has a conflicting completion")]
    Conflict(String),
    #[error("promise {0} was not found")]
    NotFound(String),
    #[error("promise waiter for {0} closed")]
    WaiterClosed(String),
    #[error("invalid stored state for promise {key}: {reason}")]
    InvalidState { key: String, reason: String },
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Clone)]
enum Completion {
    Resolved(Value),
    Rejected(String),
}

impl Completion {
    fn into_state(self) -> PromiseState {
        match self {
            Self::Resolved(value) => PromiseState::Resolved(value),
            Self::Rejected(error) => PromiseState::Rejected(error),
        }
    }
}

fn complete_state(
    key: &str,
    current: &PromiseState,
    completion: Completion,
) -> Result<Option<PromiseState>, PromiseError> {
    assert!(!key.is_empty());
    assert!(key.len() >= 1);
    let next = completion.into_state();
    match (current, next) {
        (PromiseState::Pending, next) => Ok(Some(next)),
        (PromiseState::Resolved(current), PromiseState::Resolved(next)) if current == &next => {
            Ok(None)
        }
        (PromiseState::Rejected(current), PromiseState::Rejected(next)) if current == &next => {
            Ok(None)
        }
        _ => Err(PromiseError::Conflict(key.to_owned())),
    }
}

#[derive(Debug, Default)]
pub struct PromiseStateMachine {
    states: BTreeMap<String, PromiseState>,
}

impl PromiseStateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&mut self, key: impl Into<String>) -> bool {
        let key = key.into();
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        if self.states.contains_key(&key) {
            return false;
        }
        self.states.insert(key, PromiseState::Pending);
        true
    }

    pub fn peek(&self, key: &str) -> Option<PromiseState> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.states.get(key).cloned()
    }

    pub fn resolve(&mut self, key: &str, value: Value) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.complete(key, Completion::Resolved(value))
    }

    pub fn reject(&mut self, key: &str, reason: impl Into<String>) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.complete(key, Completion::Rejected(reason.into()))
    }

    fn complete(&mut self, key: &str, completion: Completion) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let current = self
            .states
            .entry(key.to_owned())
            .or_insert(PromiseState::Pending)
            .clone();
        let next = complete_state(key, &current, completion)?;
        if let Some(next) = next {
            self.states.insert(key.to_owned(), next);
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[derive(Clone, Default)]
struct Waiters {
    senders: Arc<Mutex<BTreeMap<String, watch::Sender<PromiseState>>>>,
}

impl Waiters {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, watch::Sender<PromiseState>>> {
        match self.senders.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn subscribe(&self, key: &str) -> watch::Receiver<PromiseState> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let sender = {
            let mut senders = self.lock();
            senders
                .entry(key.to_owned())
                .or_insert_with(|| watch::channel(PromiseState::Pending).0)
                .clone()
        };
        sender.subscribe()
    }

    fn notify(&self, key: &str, state: PromiseState) {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let sender = {
            let mut senders = self.lock();
            senders
                .entry(key.to_owned())
                .or_insert_with(|| watch::channel(PromiseState::Pending).0)
                .clone()
        };
        sender.send_replace(state);
    }
}

#[derive(Clone, Copy)]
enum Target {
    Awakeable,
    Promise,
}

impl Target {
    fn lock_name(self) -> &'static str {
        match self {
            Self::Awakeable => "awakeable",
            Self::Promise => "promise",
        }
    }

    fn select(self) -> &'static str {
        match self {
            Self::Awakeable => AWAKEABLE_SELECT_SQL,
            Self::Promise => PROMISE_SELECT_SQL,
        }
    }

    fn insert(self) -> &'static str {
        match self {
            Self::Awakeable => AWAKEABLE_INSERT_SQL,
            Self::Promise => PROMISE_INSERT_SQL,
        }
    }

    fn update(self) -> &'static str {
        match self {
            Self::Awakeable => AWAKEABLE_UPDATE_SQL,
            Self::Promise => PROMISE_UPDATE_SQL,
        }
    }

    fn create(self) -> &'static str {
        match self {
            Self::Awakeable => AWAKEABLE_CREATE_SQL,
            Self::Promise => PROMISE_CREATE_SQL,
        }
    }
}

#[derive(Clone)]
pub struct DurablePromiseStore {
    pool: PgPool,
    waiters: Waiters,
}

impl DurablePromiseStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            waiters: Waiters::default(),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn install(&self) -> Result<(), PromiseError> {
        let mut tx = self.pool.begin().await?;
        sqlx::raw_sql(FLOW_AWAKEABLES_DDL).execute(&mut *tx).await?;
        sqlx::raw_sql(FLOW_PROMISES_DDL).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn create_awakeable(&self, id: AwakeableId) -> Result<bool, PromiseError> {
        self.create_target(Target::Awakeable, &id.encode()).await
    }

    pub async fn create_promise(&self, key: &str) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.create_target(Target::Promise, key).await
    }

    pub async fn resolve(&self, id: AwakeableId, value: Value) -> Result<bool, PromiseError> {
        self.complete_target(Target::Awakeable, &id.encode(), Completion::Resolved(value))
            .await
    }

    pub async fn resolve_awakeable(
        &self,
        id: AwakeableId,
        value: Value,
    ) -> Result<bool, PromiseError> {
        self.resolve(id, value).await
    }

    pub async fn reject(
        &self,
        id: AwakeableId,
        reason: impl Into<String>,
    ) -> Result<bool, PromiseError> {
        self.complete_target(
            Target::Awakeable,
            &id.encode(),
            Completion::Rejected(reason.into()),
        )
        .await
    }

    pub async fn reject_awakeable(
        &self,
        id: AwakeableId,
        reason: impl Into<String>,
    ) -> Result<bool, PromiseError> {
        self.reject(id, reason).await
    }

    pub async fn resolve_promise(&self, key: &str, value: Value) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.complete_target(Target::Promise, key, Completion::Resolved(value))
            .await
    }

    pub async fn reject_promise(
        &self,
        key: &str,
        reason: impl Into<String>,
    ) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.complete_target(Target::Promise, key, Completion::Rejected(reason.into()))
            .await
    }

    pub async fn peek(&self, id: AwakeableId) -> Result<Option<PromiseState>, PromiseError> {
        self.peek_target(Target::Awakeable, &id.encode()).await
    }

    pub async fn peek_promise(&self, key: &str) -> Result<Option<PromiseState>, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.peek_target(Target::Promise, key).await
    }

    pub async fn wait(&self, id: AwakeableId) -> Result<PromiseState, PromiseError> {
        self.wait_target(Target::Awakeable, id.encode()).await
    }

    pub async fn wait_promise(&self, key: &str) -> Result<PromiseState, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        self.wait_target(Target::Promise, key.to_owned()).await
    }

    async fn lock_target(
        tx: &mut Transaction<'_, Postgres>,
        target: Target,
        key: &str,
    ) -> Result<(), sqlx::Error> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        sqlx::query(COMPLETE_LOCK_SQL)
            .bind(target.lock_name())
            .bind(key)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    async fn create_target(&self, target: Target, key: &str) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let mut tx = self.pool.begin().await?;
        Self::lock_target(&mut tx, target, key).await?;
        let result = sqlx::query(target.create())
            .bind(key)
            .execute(&mut *tx)
            .await?;
        assert!(result.rows_affected() <= 1);
        let created = result.rows_affected() == 1;
        tx.commit().await?;
        Ok(created)
    }

    async fn peek_target(
        &self,
        target: Target,
        key: &str,
    ) -> Result<Option<PromiseState>, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let row = sqlx::query(target.select())
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(|row| decode_state(row, key)).transpose()
    }

    async fn complete_target(
        &self,
        target: Target,
        key: &str,
        completion: Completion,
    ) -> Result<bool, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let mut tx = self.pool.begin().await?;
        Self::lock_target(&mut tx, target, key).await?;
        let row = sqlx::query(target.select())
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
        let current = match row.as_ref() {
            Some(row) => decode_state(row, key)?,
            None => PromiseState::Pending,
        };
        let next = complete_state(key, &current, completion)?;
        let changed = next.is_some();
        if let Some(next) = next.clone() {
            let (state, value, error) = completion_parts(&next);
            let query = if row.is_some() {
                target.update()
            } else {
                target.insert()
            };
            let result = sqlx::query(query)
                .bind(key)
                .bind(state)
                .bind(value)
                .bind(error)
                .execute(&mut *tx)
                .await?;
            assert!(result.rows_affected() <= 1);
            if result.rows_affected() != 1 {
                return Err(PromiseError::InvalidState {
                    key: key.to_owned(),
                    reason: "completion did not update exactly one row".to_owned(),
                });
            }
        }
        tx.commit().await?;
        if let Some(next) = next {
            self.waiters.notify(key, next);
        }
        Ok(changed)
    }

    async fn wait_target(&self, target: Target, key: String) -> Result<PromiseState, PromiseError> {
        assert!(!key.is_empty());
        assert!(key.len() >= 1);
        let initial = self
            .peek_target(target, &key)
            .await?
            .ok_or_else(|| PromiseError::NotFound(key.clone()))?;
        if initial.is_terminal() {
            return Ok(initial);
        }
        let mut receiver = self.waiters.subscribe(&key);
        if receiver.borrow().is_terminal() {
            return Ok(receiver.borrow().clone());
        }
        let current = self
            .peek_target(target, &key)
            .await?
            .ok_or_else(|| PromiseError::NotFound(key.clone()))?;
        if current.is_terminal() {
            return Ok(current);
        }
        let mut attempts: u32 = 0;
        while attempts < WAIT_MAX_ATTEMPTS {
            assert!(attempts < WAIT_MAX_ATTEMPTS);
            attempts = attempts
                .checked_add(1)
                .ok_or_else(|| PromiseError::WaiterClosed(key.clone()))?;
            match tokio::time::timeout(WAIT_POLL_INTERVAL, receiver.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Err(PromiseError::WaiterClosed(key)),
                Err(_) => {
                    let state = self
                        .peek_target(target, &key)
                        .await?
                        .ok_or_else(|| PromiseError::NotFound(key.clone()))?;
                    if state.is_terminal() {
                        return Ok(state);
                    }
                }
            }
            let state = receiver.borrow().clone();
            if state.is_terminal() {
                return Ok(state);
            }
        }
        Err(PromiseError::WaiterClosed(key))
    }
}

fn completion_parts(state: &PromiseState) -> (&'static str, Option<Value>, Option<String>) {
    match state {
        PromiseState::Pending => ("pending", None, None),
        PromiseState::Resolved(value) => ("resolved", Some(value.clone()), None),
        PromiseState::Rejected(error) => ("rejected", None, Some(error.clone())),
    }
}

fn decode_state(row: &PgRow, key: &str) -> Result<PromiseState, PromiseError> {
    assert!(!key.is_empty());
    assert!(key.len() >= 1);
    let state: String = row.try_get("state")?;
    let value: Option<Value> = row.try_get("value")?;
    let error: Option<String> = row.try_get("error")?;
    match (state.as_str(), value, error) {
        ("pending", None, None) => Ok(PromiseState::Pending),
        ("resolved", Some(value), None) => Ok(PromiseState::Resolved(value)),
        ("rejected", None, Some(error)) => Ok(PromiseState::Rejected(error)),
        _ => Err(PromiseError::InvalidState {
            key: key.to_owned(),
            reason: format!("inconsistent state {state}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn awakeable_id_round_trip_and_deterministic_encoding() {
        let id = AwakeableId::new(Uuid::nil(), 0);
        let encoded = id.encode();
        assert_eq!(encoded, "prom_1_AAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let decoded = AwakeableId::decode(&encoded).expect("decode");
        assert_eq!(decoded, id);
        let parsed = encoded.parse::<AwakeableId>().expect("parse");
        assert_eq!(parsed, id);
        let padded = format!("{encoded}=");
        let padded_decoded = AwakeableId::decode(&padded).expect("padded decode");
        assert_eq!(padded_decoded, id);
        let other = AwakeableId::new(Uuid::from_u128(1), u32::MAX);
        let other_decoded = AwakeableId::decode(&other.encode()).expect("other decode");
        assert_eq!(other_decoded, other);
        assert_eq!(other.into_inner(), (Uuid::from_u128(1), u32::MAX));
    }

    #[test]
    fn awakeable_id_rejects_malformed_input() {
        assert!(AwakeableId::decode("inv_1_AAAAAAAAAAAAAAAAAAAAAAAAAAA").is_err());
        assert!(AwakeableId::decode("prom_1_!!!").is_err());
        assert!(AwakeableId::decode("prom_1_AA").is_err());
        assert_eq!(
            AwakeableId::decode(""),
            Err(AwakeableIdError::InvalidPrefix)
        );
        assert_eq!(
            AwakeableId::decode("prom"),
            Err(AwakeableIdError::InvalidPrefix)
        );
        assert_eq!(
            AwakeableId::decode("prom_1_"),
            Err(AwakeableIdError::Length)
        );
        let oversized = format!("prom_1_{}", URL_SAFE.encode([0u8; AWAKEABLE_RAW_LEN + 1]));
        assert_eq!(
            AwakeableId::decode(&oversized),
            Err(AwakeableIdError::Length)
        );
        assert_eq!(
            "".parse::<AwakeableId>(),
            Err(AwakeableIdError::InvalidPrefix)
        );
    }

    #[test]
    fn state_machine_resolve_is_idempotent() {
        let mut machine = PromiseStateMachine::new();
        assert!(machine.create("promise"));
        assert!(!machine.create("promise"));
        assert_eq!(machine.peek("promise"), Some(PromiseState::Pending));
        let first = machine
            .resolve("promise", json!({"ok": true}))
            .expect("first");
        assert!(first);
        let second = machine
            .resolve("promise", json!({"ok": true}))
            .expect("second");
        assert!(!second);
        assert_eq!(
            machine.peek("promise"),
            Some(PromiseState::Resolved(json!({"ok": true})))
        );
    }

    #[test]
    fn state_machine_reject_is_idempotent() {
        let mut machine = PromiseStateMachine::new();
        let first = machine.reject("promise", "failed").expect("first");
        assert!(first);
        let second = machine.reject("promise", "failed").expect("second");
        assert!(!second);
        assert_eq!(
            machine.peek("promise"),
            Some(PromiseState::Rejected("failed".to_owned()))
        );
    }

    #[test]
    fn state_machine_rejects_conflicting_completions() {
        let mut machine = PromiseStateMachine::new();
        let first = machine.resolve("promise", json!(1)).expect("first");
        assert!(first);
        assert!(matches!(
            machine.resolve("promise", json!(2)),
            Err(PromiseError::Conflict(key)) if key == "promise"
        ));
        assert!(machine.resolve("promise", json!(2)).is_err());
        assert!(matches!(
            machine.reject("promise", "failed"),
            Err(PromiseError::Conflict(key)) if key == "promise"
        ));
        assert!(machine.reject("promise", "failed").is_err());
        assert_eq!(
            machine.peek("promise"),
            Some(PromiseState::Resolved(json!(1)))
        );
        let mut rejected = PromiseStateMachine::new();
        let first = rejected.reject("other", "first").expect("first");
        assert!(first);
        assert!(rejected.resolve("other", json!(1)).is_err());
        assert!(rejected.reject("other", "second").is_err());
    }

    #[tokio::test]
    async fn waiters_are_woken_by_resolution_and_rejection()
    -> Result<(), Box<dyn std::error::Error>> {
        let waiters = Waiters::default();
        let mut resolved = waiters.subscribe("resolved");
        let mut rejected = waiters.subscribe("rejected");
        let resolve_task = tokio::spawn(async move {
            resolved.changed().await?;
            Ok::<_, tokio::sync::watch::error::RecvError>(resolved.borrow().clone())
        });
        let reject_task = tokio::spawn(async move {
            rejected.changed().await?;
            Ok::<_, tokio::sync::watch::error::RecvError>(rejected.borrow().clone())
        });
        waiters.notify("resolved", PromiseState::Resolved(json!({"done": true})));
        waiters.notify("rejected", PromiseState::Rejected("no".to_owned()));
        let resolved_state = tokio::time::timeout(Duration::from_secs(1), resolve_task).await???;
        let rejected_state = tokio::time::timeout(Duration::from_secs(1), reject_task).await???;
        assert_eq!(
            resolved_state,
            PromiseState::Resolved(json!({"done": true}))
        );
        assert_eq!(rejected_state, PromiseState::Rejected("no".to_owned()));
        Ok(())
    }
}
