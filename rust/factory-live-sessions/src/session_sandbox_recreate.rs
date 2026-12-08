//! Port of `POST /web/user-sessions/:sessionId/sandbox/recreate` in
//! `routes/source-control-sessions.js`, with its `abortActiveRun` helper.
//!
//! The route checks, in order: the tenant (401/403), the session (404), the owner-or-admin gate
//! (404 hidden, 403), then sandbox-recreate availability (503). Only then does it abort the
//! session's active run, wait for the run to settle, and recreate the sandbox.

use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::session_access::NOT_FOUND_ERROR;
use crate::session_manage_permission::{
    GatedSession, ManagePermission, OrgAdminCheck, Tenant, session_manage_permission,
};
use crate::session_route_tenant::{TenantGate, TenantHost, resolve_org_tenant};
use crate::session_sandbox_start::HostError;

pub const FORBIDDEN_ERROR: &str =
    "Only the session's owner or an organization admin can recreate its sandbox.";
pub const UNAVAILABLE_ERROR: &str = "Recreating sandboxes is not available on this server.";
pub const RECREATE_FAILED: &str = "[Factory Sessions] Failed to recreate session sandbox";
pub const NOT_SETTLED_WARNING: &str = "[Factory Sessions] Aborted run did not settle in time";
pub const ABORT_FAILED_WARNING: &str = "[Factory Sessions] Failed to abort the active run";
pub const SETTLE_POLL: Duration = Duration::from_millis(50);

/// The session row the route reads: its id, its owner and visibility, and its organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub session_id: String,
    pub org_id: String,
    pub user_id: String,
    pub visibility: String,
}

/// What the retirement port reports for a recreate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecreateStatus {
    Recreated,
    NotFound,
}

/// One live session's run state, as `abortActiveRun` reads it.
pub trait AbortLive {
    fn is_active(&self) -> bool;
    fn abort(&self);
}

/// The host calls the recreate route makes.
pub trait RecreateHost: TenantHost + OrgAdminCheck {
    type Live: AbortLive;
    fn session(&self, session_id: &str) -> Result<Option<SessionRecord>, HostError>;
    /// The live session, or `None` when the controller has none (or no controller exists).
    fn live_session(&self, session_id: &str) -> Result<Option<Self::Live>, HostError>;
    /// Whether the server can recreate sandboxes: retirement is wired and supported.
    fn recreate_supported(&self) -> bool;
    fn recreate_sandbox(&self, org_id: &str, session_id: &str)
    -> Result<RecreateStatus, HostError>;
    /// A `console.warn` with the session id, or with the error text when there is one.
    fn warn(&self, message: &str, session_id: &str, error: Option<&str>);
    /// A `console.error` with the session id and the error text.
    fn error(&self, message: &str, session_id: &str, error: &str);
}

/// The wait `abortActiveRun` runs before it gives up on a run that will not settle.
pub trait SettleClock {
    fn before_deadline(&mut self) -> bool;
    fn poll_wait(&mut self);
}

/// A settle clock that waits in real time for a fixed budget.
pub struct WallClock {
    deadline: Instant,
}

impl WallClock {
    pub fn new(timeout: Duration) -> Self {
        Self {
            deadline: Instant::now() + timeout,
        }
    }
}

impl SettleClock for WallClock {
    fn before_deadline(&mut self) -> bool {
        Instant::now() < self.deadline
    }

    fn poll_wait(&mut self) {
        thread::sleep(SETTLE_POLL);
    }
}

/// Port of `abortActiveRun`: abort the session's run if one is active, then wait for it to
/// settle. Returns `true` when a run was aborted, whether or not it settled.
pub fn abort_active_run<H: RecreateHost>(
    host: &H,
    session_id: &str,
    clock: &mut impl SettleClock,
) -> bool {
    let live = match host.live_session(session_id) {
        Ok(Some(live)) if live.is_active() => live,
        Ok(_) => return false,
        Err(error) => {
            host.warn(ABORT_FAILED_WARNING, session_id, Some(&error.0));
            return false;
        }
    };
    live.abort();
    while live.is_active() && clock.before_deadline() {
        clock.poll_wait();
    }
    if live.is_active() {
        host.warn(NOT_SETTLED_WARNING, session_id, None);
    }
    true
}

/// Run the recreate route for `session_id` as the viewer the host reports, returning the status
/// and body the route answers with. A host failure outside the recreate call propagates.
pub fn recreate_session_route<H: RecreateHost>(
    host: &H,
    session_id: &str,
    clock: &mut impl SettleClock,
) -> Result<(u16, Value), HostError> {
    let tenant = match resolve_org_tenant(host)? {
        TenantGate::Tenant(tenant) => tenant,
        TenantGate::Reject { status, body } => return Ok((status, body)),
    };
    let Some(session) = host.session(session_id)? else {
        return Ok(not_found());
    };
    let gated = GatedSession {
        org_id: &session.org_id,
        user_id: &session.user_id,
        visibility: &session.visibility,
    };
    let viewer = Tenant {
        org_id: &tenant.org_id,
        user_id: &tenant.user_id,
    };
    match session_manage_permission(viewer, gated, host)? {
        ManagePermission::NotFound => return Ok(not_found()),
        ManagePermission::Forbidden => return Ok(error(403, FORBIDDEN_ERROR)),
        ManagePermission::Allowed => {}
    }
    if !host.recreate_supported() {
        return Ok(error(503, UNAVAILABLE_ERROR));
    }
    let aborted = abort_active_run(host, &session.session_id, clock);
    match host.recreate_sandbox(&session.org_id, &session.session_id) {
        Ok(RecreateStatus::NotFound) => Ok(not_found()),
        Ok(RecreateStatus::Recreated) => {
            Ok((200, json!({ "recreated": true, "aborted": aborted })))
        }
        Err(failure) => {
            host.error(RECREATE_FAILED, &session.session_id, &failure.0);
            Ok(error(500, &failure.0))
        }
    }
}

fn not_found() -> (u16, Value) {
    error(404, NOT_FOUND_ERROR)
}

fn error(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "error": message }))
}
