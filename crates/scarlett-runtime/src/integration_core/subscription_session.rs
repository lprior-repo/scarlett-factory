use crate::memory::org_seed::has_resolved_org;
use serde_json::{Value, json};

use crate::integration_core::Failure;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestUser {
    pub workos_id: Option<String>,
    pub organization_id: String,
}

impl RequestUser {
    pub fn to_json(&self) -> Value {
        json!({ "workosId": self.workos_id, "organizationId": self.organization_id })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionRow {
    pub user_id: Option<String>,
    pub org_id: Option<String>,
    pub project_repository_id: Option<String>,
}

pub trait SessionLookup {
    fn get_by_session_id(&self, session_id: &str) -> Result<Option<SessionRow>, Failure>;
}

pub trait TenantCredentialPrimer {
    fn prime(&self, user: &RequestUser) -> Result<(), Failure>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionRef<'a> {
    pub id: &'a str,
    pub org_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub subscribed_by_user_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunContextError {
    Lookup(Failure),
    PrimeTenant {
        subscription_id: String,
        cause: Failure,
    },
}

impl std::fmt::Display for RunContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lookup(cause) => write!(f, "{cause}"),
            Self::PrimeTenant {
                subscription_id, ..
            } => write!(
                f,
                "Unable to prime tenant credentials for subscription {subscription_id}; not delivered."
            ),
        }
    }
}

impl std::error::Error for RunContextError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareOutcome {
    SessionNotFound,
    OrganizationUnresolved,
    OrganizationMismatch,
    Prepared(RequestUser),
}

pub(crate) fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

pub fn subscription_run_context(
    subscription: &SubscriptionRef<'_>,
    sessions: Option<&dyn SessionLookup>,
    primer: &dyn TenantCredentialPrimer,
) -> Result<Option<RequestUser>, RunContextError> {
    let mut user_id = non_empty(subscription.subscribed_by_user_id).map(str::to_owned);
    let mut org_id = subscription.org_id.map(str::to_owned);
    if user_id.is_none()
        && let (Some(session_id), Some(sessions)) = (non_empty(subscription.session_id), sessions)
    {
        let row = sessions
            .get_by_session_id(session_id)
            .map_err(RunContextError::Lookup)?;
        user_id = row.as_ref().and_then(|row| row.user_id.clone());
        org_id = row.and_then(|row| row.org_id).or(org_id);
    }
    let user = match (non_empty(user_id.as_deref()), org_id) {
        (Some(workos_id), Some(organization_id)) if has_resolved_org(Some(&organization_id)) => {
            RequestUser {
                workos_id: Some(workos_id.to_owned()),
                organization_id,
            }
        }
        _ => return Ok(None),
    };
    primer
        .prime(&user)
        .map_err(|cause| RunContextError::PrimeTenant {
            subscription_id: subscription.id.to_owned(),
            cause,
        })?;
    Ok(Some(user))
}

pub fn prepare_session_run_context(
    sessions: &dyn SessionLookup,
    primer: &dyn TenantCredentialPrimer,
    session_id: &str,
    expected_org: Option<Option<&str>>,
) -> Result<PrepareOutcome, Failure> {
    let Some(row) = sessions.get_by_session_id(session_id)? else {
        return Ok(PrepareOutcome::SessionNotFound);
    };
    if !has_resolved_org(row.org_id.as_deref()) {
        return Ok(PrepareOutcome::OrganizationUnresolved);
    }
    if expected_org.is_some_and(|expected| row.org_id.as_deref() != expected) {
        return Ok(PrepareOutcome::OrganizationMismatch);
    }
    let user = RequestUser {
        workos_id: row.user_id,
        organization_id: row.org_id.unwrap_or_default(),
    };
    primer.prime(&user)?;
    Ok(PrepareOutcome::Prepared(user))
}
