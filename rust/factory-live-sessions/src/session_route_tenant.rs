//! Port of `resolveOrgTenant` in `routes/source-control-sessions.js`: the auth gate that every
//! source-control session route runs before its own checks. It answers 401 when there is no
//! viewer and 403 when the viewer is outside an organization. An empty organization id counts as
//! absent, as the JS `!tenant.orgId` test does.

use serde_json::{Value, json};

use crate::session_sandbox_start::HostError;

pub const AUTH_REQUIRED_REASON: &str = "auth_required";
pub const ORG_REQUIRED_MESSAGE: &str = "Source-control sessions require an organization.";

/// The viewer the host reports. `org_id` is `None` for a user outside any organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostTenant {
    pub org_id: Option<String>,
    pub user_id: String,
}

/// The tenant a route runs as, once the gate has passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTenant {
    pub org_id: String,
    pub user_id: String,
}

/// The host calls the gate makes.
pub trait TenantHost {
    fn ensure_user(&self) -> Result<(), HostError>;
    fn tenant(&self) -> Option<HostTenant>;
}

/// Either the tenant, or the status and body the route answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantGate {
    Tenant(RouteTenant),
    Reject { status: u16, body: Value },
}

/// Run the tenant gate. A host failure in `ensure_user` propagates, as the JS throw does.
pub fn resolve_org_tenant(host: &impl TenantHost) -> Result<TenantGate, HostError> {
    host.ensure_user()?;
    let Some(tenant) = host.tenant() else {
        return Ok(TenantGate::Reject {
            status: 401,
            body: json!({ "error": "unauthorized", "reason": AUTH_REQUIRED_REASON }),
        });
    };
    match tenant.org_id.filter(|org_id| !org_id.is_empty()) {
        Some(org_id) => Ok(TenantGate::Tenant(RouteTenant {
            org_id,
            user_id: tenant.user_id,
        })),
        None => Ok(TenantGate::Reject {
            status: 403,
            body: json!({ "error": "organization_required", "message": ORG_REQUIRED_MESSAGE }),
        }),
    }
}
