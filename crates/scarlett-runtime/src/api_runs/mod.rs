pub mod definitions;
#[path = "definitions-pg.rs"]
mod definitions_pg;
pub mod git_materializer;
pub mod host_processes;
pub mod run_settings;
pub use definitions_pg::{PgRunDefinitions, reconcile_interrupted};
mod alias;
mod artifact_notices;
pub mod blobs;
pub mod capture;
pub mod control;
mod follow;
mod legacy;
mod manage;
pub mod pg_control;
mod pg_signal;
pub mod pairing;
mod pg_source;
pub mod run_changes;
pub mod stage_checkpoints;
pub mod run_lineage;
pub mod run_logs;
pub mod stages;
mod status;
mod store;
mod timing;
pub mod usage;
pub mod versions;

use chrono::{DateTime, Utc};
use serde_json::Value;
use thiserror::Error;
use ulid::Ulid;
use uuid::Uuid;

pub use alias::{resolve, resolve_optional};
pub use follow::{
    DEFAULT_BATCH, DEFAULT_BUFFER, DEFAULT_POLL, DEFAULT_STALL, EventSource, EventSubscription,
    FollowConfig, FollowEnd, FollowFrom, Following, GuardError, ItemBody, STREAM_PAGE_MAX,
    SourceError, StreamGuard, StreamItem, StreamPage, StreamPageRequest, follow, follow_guarded,
    read_page,
};
pub use legacy::{Action, apply};
pub use manage::{
    ArchiveTransition, DeleteHook, Deletion, archive, delete, delete_with_hooks, link_parent,
    set_title, settings, unarchive, unlink_parent,
};
pub use pg_source::PgEventSource;
pub use status::{FailureReason, RunStatus};

pub use store::{
    GET_SQL, LIST_AFTER_ACTIVE_SQL, LIST_AFTER_ALL_SQL, LIST_FIRST_ACTIVE_SQL, LIST_FIRST_ALL_SQL,
    accept_in, get, list, list_workflow, run_exists, source, start, start_with_principal,
};
pub use timing::{RunTiming, timing};

pub const PAGE_MAX: usize = 100;
pub const MAX_ORG_BYTES: usize = 256;
pub const MAX_PROJECT_BYTES: usize = 256;
pub const MAX_TITLE_BYTES: usize = 512;
pub const MAX_ALIAS_BYTES: usize = 256;
pub const MAX_KEY_BYTES: usize = 256;
pub const MAX_REQUEST_ID_BYTES: usize = 256;
pub const MAX_LABELS: usize = 64;
pub const MAX_SETTINGS: usize = 64;
pub const MAX_SOURCE_BYTES: usize = scarlett_flow::yaml_guard::MAX_SOURCE_BYTES;

#[derive(Debug, Error, Eq, PartialEq)]
pub enum ApiRunError {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("{0} too large")]
    TooLarge(&'static str),
    #[error("run not found")]
    NotFound,
    #[error("run conflicts with an existing run")]
    Conflict,
    #[error("run has children")]
    HasChildren,
    #[error("run is not in a terminal state")]
    Active,
    #[error("run budget could not be settled")]
    Budget,
    #[error("run is contended by a worker")]
    Contended,
    #[error("parent link would create a cycle")]
    Cycle,
    #[error("start unavailable: {0}")]
    Unavailable(&'static str),
    #[error("database: {0}")]
    Database(String),
}

impl From<sqlx::Error> for ApiRunError {
    fn from(error: sqlx::Error) -> Self {
        match &error {
            sqlx::Error::Database(db) if db.is_unique_violation() => Self::Conflict,
            _ => Self::Database(error.to_string()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    org: String,
    project: String,
}

impl Scope {
    pub fn new(org: impl Into<String>, project: impl Into<String>) -> Result<Self, ApiRunError> {
        let org = org.into();
        let project = project.into();
        check_identity(&org, MAX_ORG_BYTES, "org")?;
        check_identity(&project, MAX_PROJECT_BYTES, "project")?;
        Ok(Self { org, project })
    }

    pub fn org(&self) -> &str {
        &self.org
    }

    pub fn project(&self) -> &str {
        &self.project
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Identity {
    Key(String),
    Ulid(Ulid),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Parent {
    Ulid(Ulid),
    Alias(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Start {
    pub identity: Identity,
    pub source: String,
    pub context: Value,
    pub title: String,
    pub parent: Option<Parent>,
    pub labels: Value,
    pub settings: Value,
    pub alias: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: Uuid,
    pub alias: Option<String>,
    pub title: String,
    pub lifecycle: RunStatus,
    pub parent: Option<Uuid>,
    pub archived_at: Option<DateTime<Utc>>,
    pub labels: Value,
    pub settings: Value,
    pub created_at: DateTime<Utc>,
    pub workflow: Option<String>,
    pub source: Option<String>,
    pub context: Option<Value>,
    pub engine_version: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunSource {
    pub workflow: String,
    pub source: String,
    pub context: Value,
    pub engine_version: i32,
}

impl Run {
    pub fn ulid(&self) -> Ulid {
        uuid_to_ulid(self.id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageRequest {
    pub after: Option<Cursor>,
    pub limit: usize,
    pub include_archived: bool,
    pub workflow: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cursor {
    pub created_at: DateTime<Utc>,
    pub run_id: Uuid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub runs: Vec<Run>,
    pub next: Option<Cursor>,
}

pub fn ulid_to_uuid(value: Ulid) -> Uuid {
    Uuid::from_u128(value.0)
}

pub fn uuid_to_ulid(value: Uuid) -> Ulid {
    Ulid(value.as_u128())
}

pub(crate) fn check_identity(
    value: &str,
    max_bytes: usize,
    name: &'static str,
) -> Result<(), ApiRunError> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(ApiRunError::Invalid(name));
    }
    if value.len() > max_bytes {
        return Err(ApiRunError::TooLarge(name));
    }
    Ok(())
}

pub(crate) fn check_object(
    value: &Value,
    max_entries: usize,
    name: &'static str,
) -> Result<(), ApiRunError> {
    let Some(map) = value.as_object() else {
        return Err(ApiRunError::Invalid(name));
    };
    if map.len() > max_entries {
        return Err(ApiRunError::TooLarge(name));
    }
    Ok(())
}
