//! The open-run ledger as `session/run-audit.js` drives it: the run record,
//! the storage operations of `storage/domains/open-runs/base.js` behind a
//! narrow trait, the audit sink the `factory.run.*` rows go to, and the
//! legacy thread setting (`factoryOpenRuns`) that a release before the
//! ledger kept runs in. Storage itself is not ported here.

use serde_json::{Map, Value, json};

/// The thread setting that held the open-run ledger before it moved to storage.
pub const OPEN_RUNS_SETTING: &str = "factoryOpenRuns";
/// A heartbeat older than this means the owner is gone (`FACTORY_OPEN_RUN_STALE_MS`).
pub const STALE_MS: i64 = 30_000;
/// The most legacy entries one read of the setting considers (`FACTORY_LEGACY_OPEN_RUNS_READ`).
pub const LEGACY_READ_LIMIT: usize = 10;

/// Fields the legacy schema (`factoryOpenRunSchema`) keeps; zod strips the rest.
const REQUIRED_TEXT: [&str; 10] = [
    "kickoffId",
    "bindingId",
    "role",
    "startedBy",
    "orgId",
    "factoryProjectId",
    "workItemId",
    "sessionId",
    "threadId",
    "branch",
];
const OPTIONAL_TEXT: [&str; 2] = ["workItemName", "ownerId"];
const OPTIONAL_NUMBER: [&str; 2] = ["heartbeatAt", "startedAt"];

/// One open run: the ledger row's fields, exactly as the original spreads them.
#[derive(Debug, Clone, PartialEq)]
pub struct Run(pub Map<String, Value>);

impl Run {
    /// A text field; every run is built with the required text fields present.
    pub fn text(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or("")
    }

    pub fn kickoff_id(&self) -> &str {
        self.text("kickoffId")
    }

    pub fn thread_id(&self) -> &str {
        self.text("threadId")
    }

    pub fn owner_id(&self) -> Option<&str> {
        self.0.get("ownerId").and_then(Value::as_str)
    }

    pub fn heartbeat_at(&self) -> Option<f64> {
        self.0.get("heartbeatAt").and_then(Value::as_f64)
    }

    /// The run with one field set (`{...run, key: value}`).
    pub fn with(mut self, key: &str, value: Value) -> Self {
        self.0.insert(key.to_owned(), value);
        self
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.0.clone())
    }
}

/// A ledger row's end record (`{reason, endedAt}`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunEnd {
    pub reason: String,
    pub ended_at: i64,
}

/// What `OpenRunsStorage.get` returns: the run, plus its end once recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct RowView {
    pub run: Run,
    pub end: Option<RunEnd>,
}

impl RowView {
    pub fn to_json(&self) -> Value {
        match &self.end {
            Some(end) => {
                json!({"run": self.run.to_json(), "end": {"reason": end.reason, "endedAt": end.ended_at}})
            }
            None => json!({"run": self.run.to_json()}),
        }
    }
}

/// Epoch-ms clock (`Date.now()`).
pub trait Clock {
    fn now(&self) -> i64;
}

/// The audit log the run rows are written to. `Ok(false)` is a refused write.
pub trait AuditSink {
    fn record(&mut self, entry: &Value) -> Result<bool, String>;
}

/// The session's thread settings (`thread.getSetting` / `getSettingOn`).
pub trait ThreadPort {
    /// The session's current thread, if it is on one.
    fn thread_id(&self) -> Option<String>;
    fn setting(&mut self, thread_id: &str, key: &str) -> Result<Option<Value>, String>;
}

/// The open-run storage operations `run-audit.js` calls.
pub trait OpenRunLedger {
    fn import_legacy(&mut self, thread_id: &str, runs: &[Run], now: i64) -> Result<(), String>;
    /// The ids already on the ledger or already imported, in input order.
    fn known(&mut self, kickoff_ids: &[String]) -> Result<Vec<String>, String>;
    fn list_by_thread(&mut self, thread_id: &str) -> Result<Vec<Run>, String>;
    fn open(&mut self, run: &Run) -> Result<bool, String>;
    fn heartbeat(&mut self, kickoff_id: &str, owner_id: &str, at: i64) -> Result<bool, String>;
    fn get(&mut self, kickoff_id: &str) -> Result<Option<RowView>, String>;
    fn end(&mut self, kickoff_id: &str, reason: &str, ended_at: i64) -> Result<bool, String>;
    fn close(&mut self, run: &Run, at: i64) -> Result<(), String>;
    /// Ends `lost` as aborted at `at` and opens `resume` (`created_at` and the end are `at`).
    fn take_over(&mut self, lost: &[Run], resume: &Run, at: i64) -> Result<bool, String>;
}

/// `isOpenRunLiveElsewhere`: another owner renewed it within the stale window.
pub fn is_live_elsewhere(run: &Run, owner_id: &str, now: i64) -> bool {
    match (run.owner_id(), run.heartbeat_at()) {
        (Some(owner), Some(at)) => owner != owner_id && now as f64 - at < STALE_MS as f64,
        _ => false,
    }
}

/// `z.array(factoryOpenRunSchema).safeParse(stored.slice(-10))`. `None` when the
/// setting is not an array or any of the last ten entries is malformed: the
/// original then reads nothing and touches no ledger row.
pub fn parse_legacy(stored: &Value) -> Option<Vec<Run>> {
    let entries = stored.as_array()?;
    let tail = &entries[entries.len().saturating_sub(LEGACY_READ_LIMIT)..];
    tail.iter().map(legacy_entry).collect()
}

fn legacy_entry(value: &Value) -> Option<Run> {
    let object = value.as_object()?;
    let mut kept = Map::new();
    for key in REQUIRED_TEXT {
        kept.insert(key.to_owned(), object.get(key)?.as_str()?.into());
    }
    for key in OPTIONAL_TEXT {
        if let Some(found) = object.get(key) {
            kept.insert(key.to_owned(), found.as_str()?.into());
        }
    }
    for key in OPTIONAL_NUMBER {
        if let Some(found) = object.get(key) {
            found.as_f64()?;
            kept.insert(key.to_owned(), found.clone());
        }
    }
    Some(Run(kept))
}
