//! Port of the thread-attach decisions of `@mastra/core` `AgentController.createSession`:
//! the fresh-session branch (`#createSessionForResource`), the resume-only guard
//! (`#requireRecoverableThread`), and the branch for a session that already exists.
//!
//! The caller reads the resource's threads from storage and passes them in, with each
//! thread's metadata. Creating, switching and binding threads in storage stays with the caller.

use serde_json::{Map, Value};

/// A stored thread, reduced to what attach decisions read.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadRow {
    pub id: String,
    pub resource_id: String,
    pub updated_at_ms: i64,
    pub metadata: Map<String, Value>,
}

/// Refusals raised by the attach decisions. The caller maps them onto its own errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachError {
    /// A requested thread id exists but belongs to another resource.
    ThreadNotFound { thread_id: String },
    /// A resume-only session found no thread it could recover.
    SessionNotStarted { resource_id: String },
    /// An explicit resource differs from the resource of the live session with this id.
    SessionOtherResource { session_id: String },
}

/// What a fresh session binds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attach {
    /// Bind to a stored thread.
    Bind { thread_id: String },
    /// Create a thread. `None` lets storage generate the id.
    Create { thread_id: Option<String> },
    /// Bind nothing and create nothing.
    Unbound,
}

/// What an already-live session does with its thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adjust {
    /// Keep the thread the session has.
    Keep,
    /// Switch to a stored thread.
    Switch { thread_id: String },
    /// Create a thread. `None` lets storage generate the id.
    Create { thread_id: Option<String> },
}

/// The options that steer a creation. `thread_id` is `None` when absent or empty.
#[derive(Debug, Clone, Copy)]
pub struct AttachRequest<'a> {
    pub thread_id: Option<&'a str>,
    pub create_initial_thread: bool,
    pub resume_only: bool,
    /// Scope entries a thread must carry to count as this session's: each key equals the value.
    pub scope: &'a [(String, Value)],
}

fn in_scope(thread: &ThreadRow, scope: &[(String, Value)]) -> bool {
    scope
        .iter()
        .all(|(key, value)| thread.metadata.get(key) == Some(value))
}

fn is_forked_subagent(thread: &ThreadRow) -> bool {
    thread.metadata.get("forkedSubagent") == Some(&Value::Bool(true))
}

/// Threads of `resource_id` that match the scope, skipping forked subagent threads
/// the way the storage query does by default. Storage order is kept.
fn candidates<'a>(
    threads: &'a [ThreadRow],
    resource_id: &str,
    scope: &[(String, Value)],
) -> Vec<&'a ThreadRow> {
    threads
        .iter()
        .filter(|t| t.resource_id == resource_id && !is_forked_subagent(t) && in_scope(t, scope))
        .collect()
}

/// The newest candidate. On equal timestamps the earlier one in storage order wins.
fn most_recent<'a>(rows: &[&'a ThreadRow]) -> Option<&'a ThreadRow> {
    let mut best: Option<&ThreadRow> = None;
    for row in rows {
        if best.is_none_or(|b| row.updated_at_ms > b.updated_at_ms) {
            best = Some(row);
        }
    }
    best
}

/// Resume-only guard: a requested thread must belong to the resource; otherwise some
/// candidate thread must match the scope.
fn require_recoverable(
    threads: &[ThreadRow],
    resource_id: &str,
    request: AttachRequest<'_>,
) -> Result<(), AttachError> {
    let found = match request.thread_id {
        Some(id) => threads
            .iter()
            .any(|t| t.id == id && t.resource_id == resource_id),
        None => !candidates(threads, resource_id, request.scope).is_empty(),
    };
    if found {
        Ok(())
    } else {
        Err(AttachError::SessionNotStarted {
            resource_id: resource_id.to_owned(),
        })
    }
}

/// Attach decision for a session created now for `resource_id`.
pub fn plan_fresh(
    threads: &[ThreadRow],
    resource_id: &str,
    request: AttachRequest<'_>,
) -> Result<Attach, AttachError> {
    if request.resume_only {
        require_recoverable(threads, resource_id, request)?;
    }
    if let Some(id) = request.thread_id {
        return match threads.iter().find(|t| t.id == id) {
            Some(t) if t.resource_id != resource_id => Err(AttachError::ThreadNotFound {
                thread_id: id.to_owned(),
            }),
            Some(_) => Ok(Attach::Bind {
                thread_id: id.to_owned(),
            }),
            None => Ok(Attach::Create {
                thread_id: Some(id.to_owned()),
            }),
        };
    }
    let rows = candidates(threads, resource_id, request.scope);
    if let Some(row) = most_recent(&rows) {
        return Ok(Attach::Bind {
            thread_id: row.id.clone(),
        });
    }
    if request.create_initial_thread && !request.resume_only {
        Ok(Attach::Create { thread_id: None })
    } else {
        Ok(Attach::Unbound)
    }
}

/// Thread decision for a session that is already live. `current` is the thread it holds now.
pub fn plan_existing(
    threads: &[ThreadRow],
    session_resource: &str,
    current: Option<&str>,
    request: AttachRequest<'_>,
) -> Result<Adjust, AttachError> {
    match request.thread_id {
        Some(id) if Some(id) != current => match threads.iter().find(|t| t.id == id) {
            Some(t) if t.resource_id != session_resource => Err(AttachError::ThreadNotFound {
                thread_id: id.to_owned(),
            }),
            Some(_) => Ok(Adjust::Switch {
                thread_id: id.to_owned(),
            }),
            None => Ok(Adjust::Create {
                thread_id: Some(id.to_owned()),
            }),
        },
        _ if request.create_initial_thread && !request.resume_only && current.is_none() => {
            Ok(Adjust::Create { thread_id: None })
        }
        _ => Ok(Adjust::Keep),
    }
}

/// Refuses an explicit resource that differs from the live session's resource.
pub fn check_session_resource(
    session_resource: &str,
    session_id: &str,
    requested: Option<&str>,
) -> Result<(), AttachError> {
    match requested {
        Some(r) if r != session_resource => Err(AttachError::SessionOtherResource {
            session_id: session_id.to_owned(),
        }),
        _ => Ok(()),
    }
}
