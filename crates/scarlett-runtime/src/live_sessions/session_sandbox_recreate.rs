use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::live_sessions::session_access::NOT_FOUND_ERROR;
use crate::live_sessions::session_manage_permission::{
    GatedSession, ManagePermission, OrgAdminCheck, Tenant, session_manage_permission,
};
use crate::live_sessions::session_route_tenant::{TenantGate, TenantHost, resolve_org_tenant};
use crate::live_sessions::session_sandbox_start::HostError;

pub const FORBIDDEN_ERROR: &str =
    "Only the session's owner or an organization admin can recreate its sandbox.";
pub const UNAVAILABLE_ERROR: &str = "Recreating sandboxes is not available on this server.";
pub const RECREATE_FAILED: &str = "[Factory Sessions] Failed to recreate session sandbox";
pub const NOT_SETTLED_WARNING: &str = "[Factory Sessions] Aborted run did not settle in time";
pub const ABORT_FAILED_WARNING: &str = "[Factory Sessions] Failed to abort the active run";
pub const SETTLE_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub session_id: String,
    pub org_id: String,
    pub user_id: String,
    pub visibility: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecreateStatus {
    Recreated,
    NotFound,
}

pub trait AbortLive {
    fn is_active(&self) -> bool;
    fn abort(&self);
}

pub trait RecreateHost: TenantHost + OrgAdminCheck {
    type Live: AbortLive;
    fn session(&self, session_id: &str) -> Result<Option<SessionRecord>, HostError>;
    fn live_session(&self, session_id: &str) -> Result<Option<Self::Live>, HostError>;
    fn recreate_supported(&self) -> bool;
    fn recreate_sandbox(&self, org_id: &str, session_id: &str)
    -> Result<RecreateStatus, HostError>;
    fn warn(&self, message: &str, session_id: &str, error: Option<&str>);
    fn error(&self, message: &str, session_id: &str, error: &str);
}

pub trait SettleClock {
    fn before_deadline(&mut self) -> bool;
    fn poll_wait(&mut self);
}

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
