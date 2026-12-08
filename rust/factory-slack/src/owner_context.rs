//! `prepareExistingSessionOwnerContext` (`integrations/slack/slack.js`): decide
//! which Factory session a Slack message runs under, and whether its sender may
//! run it. The thread's session comes from [`slack_thread_session_id`]; the
//! preparation step (request context, tenant credentials) and the thread-run
//! binding lookup are not ported here and sit behind [`SessionRunPreparer`] and
//! [`ThreadRunBindings`].

use std::fmt;

use crate::association::{
    Resolved, RunBindings, SessionRow, SessionStore, ThreadRef, ThreadStore, Visibility,
    slack_thread_session_id,
};

/// Outcome of `prepareSessionRunContext` for a session that exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPrep {
    Prepared,
    /// The row's organization is blank.
    OrganizationUnresolved,
    /// The row belongs to an organization other than the one requested.
    OrganizationMismatch,
}

/// Sets the request user for a session and primes its tenant credentials.
pub trait SessionRunPreparer {
    fn prepare(&self, session_id: &str, expected_org_id: &str) -> SessionPrep;
}

/// The thread-run binding that can override a session's project.
pub trait ThreadRunBindings {
    /// The project of the run binding for this thread, when one exists.
    fn find_run_project(
        &self,
        org_id: &str,
        resource_id: &str,
        session_id: &str,
        thread_id: &str,
    ) -> Option<String>;
}

/// The session a run is resolved for, with the row's project as the fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRun {
    pub session_id: String,
    pub org_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub row_project_id: String,
}

/// How the run's Factory project is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunFactory {
    None,
    NewThread,
    Session(SessionRun),
}

/// Result of a non-throwing owner check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerStatus {
    Ready(RunFactory),
    AccessDenied,
    OrganizationMismatch,
}

/// The owner check throws (`Error`) in these cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerError {
    NoInternalThread { thread_id: String },
    NoOrganization { session_id: String },
    NoSessionRow { session_id: String },
    OrganizationUnresolved { session_id: String },
}

impl fmt::Display for OwnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoInternalThread { thread_id } => write!(
                f,
                "Could not resolve the internal Slack thread for {thread_id}."
            ),
            Self::NoOrganization { session_id } => write!(
                f,
                "Could not authorize the owner of Slack Factory session {session_id}: the sender's account link has no organization."
            ),
            Self::NoSessionRow { session_id } => write!(
                f,
                "Could not authorize the owner of Slack Factory session {session_id}: no source-control session row exists for it, or its project repository row is missing."
            ),
            Self::OrganizationUnresolved { session_id } => write!(
                f,
                "Could not authorize the owner of Slack Factory session {session_id}: its source-control session row has no organization."
            ),
        }
    }
}

impl std::error::Error for OwnerError {}

/// What the caller knows about the message and its configuration.
#[derive(Debug, Clone, Copy)]
pub struct OwnerRequest<'a> {
    /// The Slack thread being answered, named in the missing-thread error.
    pub slack_thread_id: &'a str,
    pub expected_org_id: Option<&'a str>,
    pub sender_user_id: Option<&'a str>,
    pub require_internal_thread: bool,
    pub has_source_controls: bool,
}

/// Decide the owner context for a Slack thread's Factory session.
///
/// `internal` is the internal Slack thread, already found by the caller.
pub fn prepare_existing_session_owner(
    sessions: &impl SessionStore,
    threads: &impl ThreadStore,
    runs: &impl RunBindings,
    preparer: &impl SessionRunPreparer,
    internal: Option<&ThreadRef>,
    request: &OwnerRequest<'_>,
) -> Result<OwnerStatus, OwnerError> {
    if !request.has_source_controls && !request.require_internal_thread {
        return Ok(OwnerStatus::Ready(RunFactory::None));
    }
    let Some(internal) = internal else {
        return missing_internal_thread(request);
    };
    if !request.has_source_controls || internal.resource_id.starts_with("channel:") {
        return Ok(OwnerStatus::Ready(RunFactory::None));
    }
    let session_id = match slack_thread_session_id(sessions, threads, runs, internal) {
        Some(Resolved::Session(id)) => id,
        Some(Resolved::Unclaimed) => return Ok(OwnerStatus::AccessDenied),
        None => internal.resource_id.clone(),
    };
    let row = sessions.session_by_id(&session_id);
    if is_other_members_private_session(row.as_ref(), request) {
        return Ok(OwnerStatus::AccessDenied);
    }
    // JS `if (!options.expectedOrgId)`: an empty organization is as absent as a missing one.
    let Some(org_id) = request.expected_org_id.filter(|org| !org.is_empty()) else {
        return Err(OwnerError::NoOrganization { session_id });
    };
    let Some(row) = row else {
        return Err(OwnerError::NoSessionRow { session_id });
    };
    match preparer.prepare(&session_id, org_id) {
        SessionPrep::Prepared => {}
        SessionPrep::OrganizationMismatch => return Ok(OwnerStatus::OrganizationMismatch),
        SessionPrep::OrganizationUnresolved => {
            return Err(OwnerError::OrganizationUnresolved { session_id });
        }
    }
    Ok(match row.factory_project_id.filter(|id| !id.is_empty()) {
        None => OwnerStatus::Ready(RunFactory::None),
        Some(row_project_id) => OwnerStatus::Ready(RunFactory::Session(SessionRun {
            session_id,
            org_id: org_id.to_owned(),
            resource_id: internal.resource_id.clone(),
            thread_id: internal.id.clone(),
            row_project_id,
        })),
    })
}

/// No internal thread: an error when one is required, else a new thread when the
/// Slack side has source controls to create one in.
fn missing_internal_thread(request: &OwnerRequest<'_>) -> Result<OwnerStatus, OwnerError> {
    if request.require_internal_thread {
        return Err(OwnerError::NoInternalThread {
            thread_id: request.slack_thread_id.to_owned(),
        });
    }
    let run = if request.has_source_controls {
        RunFactory::NewThread
    } else {
        RunFactory::None
    };
    Ok(OwnerStatus::Ready(run))
}

/// A private session in the requested organization may run only for its owner.
fn is_other_members_private_session(row: Option<&SessionRow>, request: &OwnerRequest<'_>) -> bool {
    let Some(row) = row else { return false };
    request.expected_org_id == Some(row.org_id.as_str())
        && row.visibility == Visibility::Private
        && request.sender_user_id != Some(row.user_id.as_str())
}

/// The project a session's run uses: its thread-run binding, else the row's.
pub fn resolve_run_project(runs: &impl ThreadRunBindings, run: &SessionRun) -> String {
    runs.find_run_project(
        &run.org_id,
        &run.resource_id,
        &run.session_id,
        &run.thread_id,
    )
    .unwrap_or_else(|| run.row_project_id.clone())
}
