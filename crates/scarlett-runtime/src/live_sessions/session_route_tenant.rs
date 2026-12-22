use serde_json::{Value, json};

use crate::live_sessions::session_sandbox_start::HostError;

pub const AUTH_REQUIRED_REASON: &str = "auth_required";
pub const ORG_REQUIRED_MESSAGE: &str = "Source-control sessions require an organization.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostTenant {
    pub org_id: Option<String>,
    pub user_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTenant {
    pub org_id: String,
    pub user_id: String,
}

pub trait TenantHost {
    fn ensure_user(&self) -> Result<(), HostError>;
    fn tenant(&self) -> Option<HostTenant>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantGate {
    Tenant(RouteTenant),
    Reject { status: u16, body: Value },
}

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
