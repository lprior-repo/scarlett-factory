use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct ThreadRow {
    pub id: String,
    pub resource_id: String,
    pub updated_at_ms: i64,
    pub metadata: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachError {
    ThreadNotFound { thread_id: String },
    SessionNotStarted { resource_id: String },
    SessionOtherResource { session_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attach {
    Bind { thread_id: String },
    Create { thread_id: Option<String> },
    Unbound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adjust {
    Keep,
    Switch { thread_id: String },
    Create { thread_id: Option<String> },
}

#[derive(Debug, Clone, Copy)]
pub struct AttachRequest<'a> {
    pub thread_id: Option<&'a str>,
    pub create_initial_thread: bool,
    pub resume_only: bool,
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

fn most_recent<'a>(rows: &[&'a ThreadRow]) -> Option<&'a ThreadRow> {
    let mut best: Option<&ThreadRow> = None;
    for row in rows {
        if best.is_none_or(|b| row.updated_at_ms > b.updated_at_ms) {
            best = Some(row);
        }
    }
    best
}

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
