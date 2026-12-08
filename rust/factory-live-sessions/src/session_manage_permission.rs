//! Port of `sessionManagePermission` in `routes/source-control-sessions.js`: who may manage a
//! session's sandbox. The session must be in the tenant's organization, a private session is
//! visible only to its owner, the owner is allowed, and anyone else is allowed only when the
//! organization admin check passes. The admin check is a provider call, so owners never make it.
//!
//! The owner-or-admin gate is the only authorization check on the sandbox start route. The
//! installed `@mastra/factory` dist has no FGA check and no thread lock around session create.

use crate::session_sandbox_start::HostError;

/// The outcome of the gate: `NotFound` hides a session from a viewer who may not see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagePermission {
    Allowed,
    Forbidden,
    NotFound,
}

/// The tenant the request runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tenant<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
}

/// The session fields the gate reads. `visibility` is `"private"` or `"org"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatedSession<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub visibility: &'a str,
}

/// The provider call that tells whether a user administers an organization.
pub trait OrgAdminCheck {
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError>;
}

/// Decide who may manage `session`'s sandbox for `tenant`. The admin check runs only for a
/// non-owner in the session's organization on an org-visible session.
pub fn session_manage_permission(
    tenant: Tenant<'_>,
    session: GatedSession<'_>,
    admin: &impl OrgAdminCheck,
) -> Result<ManagePermission, HostError> {
    if session.org_id != tenant.org_id {
        return Ok(ManagePermission::NotFound);
    }
    let is_owner = session.user_id == tenant.user_id;
    if session.visibility == "private" && !is_owner {
        return Ok(ManagePermission::NotFound);
    }
    if is_owner {
        return Ok(ManagePermission::Allowed);
    }
    if admin.is_organization_admin(session.org_id)? {
        Ok(ManagePermission::Allowed)
    } else {
        Ok(ManagePermission::Forbidden)
    }
}
