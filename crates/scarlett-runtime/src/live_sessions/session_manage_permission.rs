use crate::live_sessions::session_sandbox_start::HostError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagePermission {
    Allowed,
    Forbidden,
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tenant<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatedSession<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub visibility: &'a str,
}

pub trait OrgAdminCheck {
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError>;
}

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
