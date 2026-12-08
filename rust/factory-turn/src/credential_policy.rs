//! Billing authority for a turn: who a provider credential is read for and which
//! Factory project's model policy applies. Port of `session/credential-policy.js`
//! and the `tenantOrgId` / `effectiveModelScope` / authenticated-tenant helpers it
//! imports.

use serde_json::Value;

use crate::FactoryError;
use crate::ports::{
    CredentialScope, Deps, PersonalDefaults, RunBinding, ScopeContext, SourceSession, Tenant,
    ThreadRef,
};
use crate::request::RequestContext;

/// The policy a turn runs under when it has an authenticated principal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactoryModelPolicy {
    pub factory_project_id: Option<String>,
    pub factory_default_model_id: Option<String>,
    pub tenant: Tenant,
}

const OWNERSHIP_UNAVAILABLE: &str = "Factory session ownership is unavailable.";
const NOT_AVAILABLE: &str = "Factory session is not available to the current user.";
const POLICY_UNAVAILABLE: &str = "Factory model policy is unavailable.";

/// `effectiveModelScope`: a hybrid scope resolves to the Factory's for a run and
/// to the user's for a session; every other scope is returned unchanged.
pub fn effective_model_scope(scope: CredentialScope, context: ScopeContext) -> CredentialScope {
    match (scope, context) {
        (CredentialScope::Hybrid, ScopeContext::Run) => CredentialScope::Factory,
        (CredentialScope::Hybrid, ScopeContext::Session) => CredentialScope::User,
        (other, _) => other,
    }
}

/// `tenantOrgId`: the tenant's organization, or the per-user rung for personal accounts.
pub fn tenant_org_id(tenant: &Tenant) -> String {
    tenant
        .org_id
        .clone()
        .unwrap_or_else(|| format!("user:{}", tenant.user_id))
}

/// Whether `value` is a canonical UUID (`UUID_PATTERN`, anchored, case-insensitive hex).
pub fn is_factory_project_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn is_js_object(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// `resolveAuthenticatedCredentialTenant`: the principal from the raw `user`
/// request value. Accepts either a bare user or a `{ user, session }` wrapper.
/// A present but non-string organization id refuses the principal.
pub fn resolve_authenticated_credential_tenant(user: Option<&Value>) -> Option<Tenant> {
    let raw = user?;
    if !is_js_object(raw) {
        return None;
    }
    let (user_value, org_source) = match (
        raw.get("user").filter(|v| is_js_object(v)),
        raw.get("session").filter(|v| is_js_object(v)),
    ) {
        (Some(inner), Some(session)) => (inner, session.get("activeOrganizationId")),
        _ => (raw, raw.get("organizationId")),
    };
    let id_value = match user_value.get("workosId") {
        Some(value) if !value.is_null() => Some(value),
        _ => user_value.get("id"),
    };
    let user_id = id_value
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let org_id = match org_source {
        None => None,
        Some(Value::String(org)) => Some(org.clone()),
        Some(_) => return None,
    };
    Some(Tenant {
        org_id,
        user_id: user_id.to_owned(),
        credential_scope: CredentialScope::User,
    })
}

fn principal_only(tenant: Tenant) -> FactoryModelPolicy {
    FactoryModelPolicy {
        factory_project_id: None,
        factory_default_model_id: None,
        tenant,
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// `threadRunBinding`: no lookup without a thread id.
pub(crate) fn thread_run_binding(
    deps: &Deps<'_>,
    org_id: &str,
    resource_id: &str,
    session_id: &str,
    thread_id: Option<&str>,
) -> Result<Option<crate::ports::RunBinding>, FactoryError> {
    let Some(thread_id) = non_empty(thread_id) else {
        return Ok(None);
    };
    deps.work_items.find_run_binding_by_thread(&ThreadRef {
        org_id: org_id.to_owned(),
        resource_id: resource_id.to_owned(),
        session_id: session_id.to_owned(),
        thread_id: thread_id.to_owned(),
    })
}

/// `resolveFactoryModelPolicy`: the shared invocation and model-picker policy.
/// Client-supplied owner or scope is never trusted; ownership is read from the
/// source session, the project, and the durable run binding.
pub fn resolve_factory_model_policy(
    ctx: &RequestContext<'_>,
    deps: &Deps<'_>,
) -> Result<Option<FactoryModelPolicy>, FactoryError> {
    let Some(principal) = resolve_authenticated_credential_tenant(ctx.user) else {
        return Ok(None);
    };
    let Some(controller) = ctx.controller else {
        return Ok(Some(principal_only(principal)));
    };
    let (Some(session_id), Some(resource_id)) = (
        non_empty(controller.session_id()),
        non_empty(controller.resource_id()),
    ) else {
        return Ok(Some(principal_only(principal)));
    };

    let source = deps.source_control.get_by_session_id(session_id)?;
    let binding = match non_empty(principal.org_id.as_deref()) {
        Some(org_id) => thread_run_binding(
            deps,
            org_id,
            resource_id,
            session_id,
            controller.thread_id(),
        )?,
        None => None,
    };

    match source {
        None => {
            unsourced_policy(deps, principal, session_id, resource_id, binding.is_some()).map(Some)
        }
        Some(source) => sourced_policy(deps, principal, source, binding).map(Some),
    }
}

/// A session with no source row: a principal's own resource, or a Factory project
/// whose id is the session id, both only when no run binding exists.
fn unsourced_policy(
    deps: &Deps<'_>,
    principal: Tenant,
    session_id: &str,
    resource_id: &str,
    has_binding: bool,
) -> Result<FactoryModelPolicy, FactoryError> {
    if !has_binding && (resource_id == principal.user_id || resource_id.starts_with("channel:")) {
        return Ok(principal_only(principal));
    }
    let factory_project =
        if !has_binding && session_id == resource_id && is_factory_project_uuid(resource_id) {
            deps.projects.get_by_id(resource_id)?
        } else {
            None
        };
    match factory_project {
        Some(project) if project.org_id == principal.org_id => Ok(FactoryModelPolicy {
            factory_project_id: Some(project.id),
            factory_default_model_id: project.default_model_id,
            tenant: Tenant {
                credential_scope: effective_model_scope(project.model_scope, ScopeContext::Session),
                ..principal
            },
        }),
        _ => Err(FactoryError::new(OWNERSHIP_UNAVAILABLE)),
    }
}

/// A session with a source row: ownership is checked against the principal, and
/// the project comes from the run binding when one exists, else from the source.
fn sourced_policy(
    deps: &Deps<'_>,
    principal: Tenant,
    source: SourceSession,
    binding: Option<RunBinding>,
) -> Result<FactoryModelPolicy, FactoryError> {
    if source.org_id != principal.org_id
        || (source.is_private && source.user_id != principal.user_id)
    {
        return Err(FactoryError::new(NOT_AVAILABLE));
    }
    let source_project_id = non_empty(source.factory_project_id.as_deref())
        .ok_or_else(|| FactoryError::new(OWNERSHIP_UNAVAILABLE))?;
    let project_id = binding
        .as_ref()
        .map_or(source_project_id, |b| b.factory_project_id.as_str());
    let project = deps
        .projects
        .get_by_id(project_id)?
        .filter(|project| project.org_id == source.org_id)
        .ok_or_else(|| FactoryError::new(POLICY_UNAVAILABLE))?;
    let scope_context = if binding.is_some() {
        ScopeContext::Run
    } else {
        ScopeContext::Session
    };
    Ok(FactoryModelPolicy {
        factory_project_id: Some(project.id),
        factory_default_model_id: project.default_model_id,
        tenant: Tenant {
            org_id: project.org_id,
            user_id: source.user_id,
            credential_scope: effective_model_scope(project.model_scope, scope_context),
        },
    })
}

/// `routedPersonalDefaults`: the personal defaults a tenant runs on; none on
/// Factory routing.
pub fn routed_personal_defaults(
    tenant: &Tenant,
    deps: &Deps<'_>,
) -> Result<Option<PersonalDefaults>, FactoryError> {
    if tenant.credential_scope == CredentialScope::Factory {
        return Ok(None);
    }
    deps.model_defaults.ensure_ready()?;
    deps.model_defaults
        .get(&tenant_org_id(tenant), &tenant.user_id)
}
