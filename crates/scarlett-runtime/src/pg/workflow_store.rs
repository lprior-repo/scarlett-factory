//! Saves workflow runs in Postgres.
//!
//! One writer owns a run. It holds an advisory lock on its own connection and
//! sends every write through that connection. If the connection drops, the
//! lock ends and the old writer can't write again, so no timeout or heartbeat
//! is needed and two servers never write to one run.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use scarlett_workflow::store::{
    Access, Digest, LogId, OwnerId, Record, RunKey, RunLogs, RunStore, StoreError,
};
use serde_json::Value;
use sqlx::types::Json;
use sqlx::{ConnectOptions, PgConnection, PgExecutor, PgPool};
use tokio::sync::Mutex;

pub struct PgRunStore {
    pool: PgPool,
    /// Writers in this process, so a retry by the same owner shares its lock.
    writers: Mutex<HashMap<RunKey, Weak<Run>>>,
}

struct Run {
    pool: PgPool,
    key: RunKey,
    owner: Option<OwnerId>,
    /// The connection that holds the lock. A reader has none.
    writer: Option<Mutex<PgConnection>>,
}

/// Two servers must agree on this lock, so its text never changes.
const LOCK: &str = "SELECT pg_advisory_lock(hashtextextended('scarlett.workflow_run:' || $1, 0))";
/// Covers the moment between an old connection closing and Postgres noticing.
const LOCK_WAIT: &str = "SET lock_timeout = '2s'";
const LOCK_NOT_AVAILABLE: &str = "55P03";

fn locator(key: &RunKey) -> String {
    format!("workflow run {key}")
}

fn failed(key: &RunKey, action: &'static str) -> impl FnOnce(sqlx::Error) -> StoreError {
    let locator = locator(key);
    move |error| StoreError::backend(locator, action, error)
}

fn log_name(log: &LogId) -> String {
    match log {
        LogId::Coordinator => "coordinator".to_owned(),
        LogId::Resources => "resources".to_owned(),
        LogId::Execution(id) => format!("execution:{}", id.raw()),
    }
}

impl PgRunStore {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            writers: Mutex::default(),
        }
    }

    async fn stored_owner(&self, key: &RunKey) -> Result<Option<OwnerId>, StoreError> {
        sqlx::query_scalar::<_, String>(
            "SELECT owner_id FROM scarlett.workflow_run WHERE run_id = $1",
        )
        .bind(key.as_str())
        .fetch_optional(&self.pool)
        .await
        .map(|owner| owner.map(OwnerId::new))
        .map_err(failed(key, "read the run"))
    }

    async fn write_access(
        &self,
        key: &RunKey,
        owner: OwnerId,
        create: bool,
    ) -> Result<Arc<Run>, StoreError> {
        let mut writers = self.writers.lock().await;
        let live = writers.get(key).and_then(Weak::upgrade);
        let stored = self.stored_owner(key).await?;
        match (&stored, create) {
            (Some(_), true) => {
                return Err(StoreError::Exists {
                    key: key.clone(),
                    locator: locator(key),
                });
            }
            (None, false) => return Err(not_found(key)),
            _ => {}
        }
        if let Some(run) = live {
            if run.owner.as_ref() == Some(&owner) {
                return Ok(run);
            }
            return Err(leased(key, run.owner.clone().or(stored)));
        }
        let mut connection = self
            .pool
            .connect_options()
            .connect()
            .await
            .map_err(failed(key, "connect"))?;
        sqlx::query(LOCK_WAIT)
            .execute(&mut connection)
            .await
            .map_err(failed(key, "set the lock wait"))?;
        if let Err(error) = sqlx::query(LOCK)
            .bind(key.as_str())
            .execute(&mut connection)
            .await
        {
            let code = error.as_database_error().and_then(|error| error.code());
            return Err(if code.as_deref() == Some(LOCK_NOT_AVAILABLE) {
                leased(key, self.stored_owner(key).await?)
            } else {
                failed(key, "lock the run")(error)
            });
        }
        let statement = if create {
            "INSERT INTO scarlett.workflow_run (run_id, owner_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING"
        } else {
            "UPDATE scarlett.workflow_run SET owner_id = $2 WHERE run_id = $1"
        };
        let written = sqlx::query(statement)
            .bind(key.as_str())
            .bind(owner.as_str())
            .execute(&mut connection)
            .await
            .map_err(failed(key, "take the run"))?;
        if written.rows_affected() == 0 {
            // Another server created or removed it while this one waited.
            return Err(if create {
                StoreError::Exists {
                    key: key.clone(),
                    locator: locator(key),
                }
            } else {
                not_found(key)
            });
        }
        let run = Arc::new(Run {
            pool: self.pool.clone(),
            key: key.clone(),
            owner: Some(owner),
            writer: Some(Mutex::new(connection)),
        });
        writers.retain(|_, run| run.strong_count() > 0);
        writers.insert(key.clone(), Arc::downgrade(&run));
        Ok(run)
    }
}

fn not_found(key: &RunKey) -> StoreError {
    StoreError::NotFound {
        key: key.clone(),
        locator: locator(key),
    }
}

fn leased(key: &RunKey, owner: Option<OwnerId>) -> StoreError {
    StoreError::Leased {
        locator: locator(key),
        owner: owner.unwrap_or_else(|| OwnerId::new("unknown")),
    }
}

#[async_trait::async_trait]
impl RunStore for PgRunStore {
    async fn open(&self, key: &RunKey, access: Access) -> Result<Arc<dyn RunLogs>, StoreError> {
        let run = match access {
            Access::Create { owner } => self.write_access(key, owner, true).await?,
            Access::Write { owner } => self.write_access(key, owner, false).await?,
            Access::Read => {
                self.stored_owner(key)
                    .await?
                    .ok_or_else(|| not_found(key))?;
                Arc::new(Run {
                    pool: self.pool.clone(),
                    key: key.clone(),
                    owner: None,
                    writer: None,
                })
            }
        };
        Ok(run)
    }
}

impl Run {
    async fn records(
        &self,
        executor: impl PgExecutor<'_>,
        log: &LogId,
        from: i64,
    ) -> Result<Vec<Record>, StoreError> {
        let rows: Vec<Json<Value>> = sqlx::query_scalar(
            "SELECT body FROM scarlett.workflow_event
             WHERE run_id = $1 AND log = $2 AND seq >= $3 ORDER BY seq",
        )
        .bind(self.key.as_str())
        .bind(log_name(log))
        .bind(from)
        .fetch_all(executor)
        .await
        .map_err(failed(&self.key, "read events"))?;
        rows.into_iter()
            .map(|Json(body)| {
                Record::from_value(body).map_err(|error| {
                    StoreError::backend(self.locator(), "read a stored event", error)
                })
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl RunLogs for Run {
    fn locator(&self) -> String {
        locator(&self.key)
    }

    async fn append(&self, log: &LogId, records: &[Record]) -> Result<(), StoreError> {
        let writer = self.writer.as_ref().ok_or(StoreError::ReadOnly)?;
        let Some(first) = records.first() else {
            return Ok(());
        };
        let conflict = |seq| StoreError::Conflict { log: *log, seq };
        let from = i64::try_from(first.seq).map_err(|_| conflict(first.seq))?;
        let mut connection = writer.lock().await;
        // Reading one record back also finds a gap before the first one.
        let stored = self
            .records(&mut *connection, log, from.saturating_sub(1))
            .await?;
        let mut known: HashMap<u64, Record> = stored
            .into_iter()
            .map(|record| (record.seq, record))
            .collect();
        let mut seqs = Vec::new();
        let mut bodies = Vec::new();
        for (record, seq) in records.iter().zip(from..) {
            if i64::try_from(record.seq) != Ok(seq) {
                return Err(conflict(record.seq));
            }
            if let Some(existing) = known.get(&record.seq) {
                if existing != record {
                    return Err(conflict(record.seq));
                }
                continue;
            }
            if record.seq > 0 && !known.contains_key(&(record.seq - 1)) {
                return Err(conflict(record.seq));
            }
            seqs.push(seq);
            bodies.push(record.record.to_string());
            known.insert(record.seq, record.clone());
        }
        if seqs.is_empty() {
            return Ok(());
        }
        // Sent as text: sqlx sends JSON arrays as jsonb, which would rewrite them.
        sqlx::query(
            "INSERT INTO scarlett.workflow_event (run_id, log, seq, body)
             SELECT $1, $2, seq, body::json FROM unnest($3::bigint[], $4::text[]) AS new(seq, body)",
        )
        .bind(self.key.as_str())
        .bind(log_name(log))
        .bind(seqs)
        .bind(bodies)
        .execute(&mut *connection)
        .await
        .map(drop)
        .map_err(failed(&self.key, "append events"))
    }

    async fn read(&self, log: &LogId) -> Result<Vec<Record>, StoreError> {
        self.records(&self.pool, log, 0).await
    }

    async fn read_from(&self, log: &LogId, seq: u64) -> Result<Vec<Record>, StoreError> {
        match i64::try_from(seq) {
            Ok(from) => self.records(&self.pool, log, from).await,
            Err(_) => Ok(Vec::new()),
        }
    }

    async fn put_blob(&self, bytes: &[u8]) -> Result<Digest, StoreError> {
        let writer = self.writer.as_ref().ok_or(StoreError::ReadOnly)?;
        let digest = Digest::of(bytes);
        sqlx::query(
            "INSERT INTO scarlett.workflow_blob (run_id, digest, bytes) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
        )
        .bind(self.key.as_str())
        .bind(digest.as_bytes().as_slice())
        .bind(bytes)
        .execute(&mut *writer.lock().await)
        .await
        .map_err(failed(&self.key, "store a graph"))?;
        Ok(digest)
    }

    async fn get_blob(&self, digest: Digest) -> Result<Option<Vec<u8>>, StoreError> {
        sqlx::query_scalar(
            "SELECT bytes FROM scarlett.workflow_blob WHERE run_id = $1 AND digest = $2",
        )
        .bind(self.key.as_str())
        .bind(digest.as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed(&self.key, "read a graph"))
    }
}
