//! Port of `integrations/subscription-session.js`: the request user a
//! provider-triggered run executes under, and the Factory session owner
//! resolution used when a run has no inbound request.
//!
//! Not ported here: `resolveSubscriptionSession` and `createSessionAsRowOwner`,
//! which drive the controller and thread runtime. See `rust/MAP.md`.

use mastra_memory::org_seed::has_resolved_org;
use serde_json::{Value, json};

use crate::{BoxFuture, Failure};

/// The `user` entry a run's request context carries: `{workosId, organizationId}`.
/// `workos_id` is optional because JavaScript passes a session row's `userId`
/// through unchecked; tenant priming decides whether that identity is usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestUser {
    pub workos_id: Option<String>,
    pub organization_id: String,
}

impl RequestUser {
    /// The JSON shape the JavaScript request context stores.
    pub fn to_json(&self) -> Value {
        json!({ "workosId": self.workos_id, "organizationId": self.organization_id })
    }
}

/// The fields of a Factory session row the run context reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionRow {
    pub user_id: Option<String>,
    pub org_id: Option<String>,
    pub project_repository_id: Option<String>,
}

/// Reads Factory session rows (`sourceControl.sessions.getBySessionId`).
pub trait SessionLookup: Send + Sync {
    fn get_by_session_id<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Option<SessionRow>>;
}

/// Primes tenant credentials for a request user (`primeTenantCredentialsForRequestContext`).
/// An error means the tenant's credentials could not be resolved.
pub trait TenantCredentialPrimer: Send + Sync {
    fn prime<'a>(&'a self, user: &'a RequestUser) -> BoxFuture<'a, ()>;
}

/// The subscription fields `subscriptionRunContext` reads. Empty strings are
/// passed as `Some("")`; the JavaScript truthiness checks happen here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionRef<'a> {
    pub id: &'a str,
    pub org_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub subscribed_by_user_id: Option<&'a str>,
}

/// Failures of [`subscription_run_context`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunContextError {
    /// The session row lookup failed.
    Lookup(Failure),
    /// Tenant credential priming failed for the subscription's run.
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

/// Outcome of [`prepare_session_run_context`]; the non-prepared arms leave the
/// request context untouched, so credential resolution fails closed.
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

/// `subscriptionRunContext`: the subscribing user in the subscription's org. A
/// subscription without `subscribed_by_user_id` falls back to its session row
/// (only when it names a session and a lookup is available). Returns `None`
/// when no user or no resolved org remains.
pub async fn subscription_run_context(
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
            .await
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
        .await
        .map_err(|cause| RunContextError::PrimeTenant {
            subscription_id: subscription.id.to_owned(),
            cause,
        })?;
    Ok(Some(user))
}

/// `prepareSessionRunContext`: the owner of a Factory session, in its org, for a
/// run with no inbound request. `expected_org` is `None` when the caller does
/// not constrain the org, and `Some(value)` when it must match exactly
/// (`Some(None)` never matches a resolved org).
pub async fn prepare_session_run_context(
    sessions: &dyn SessionLookup,
    primer: &dyn TenantCredentialPrimer,
    session_id: &str,
    expected_org: Option<Option<&str>>,
) -> Result<PrepareOutcome, Failure> {
    let Some(row) = sessions.get_by_session_id(session_id).await? else {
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
    primer.prime(&user).await?;
    Ok(PrepareOutcome::Prepared(user))
}
