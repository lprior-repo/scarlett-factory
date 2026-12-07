//! Port of `session/default-model-hydration.js`: seeds a new chat's scoped
//! default model. A chat with a user message, or a bound run, keeps the model it
//! has. Provider defaults and tenant credential priming sit behind
//! `ProviderDefaults` and `TenantPriming`; the JavaScript they stand for lives in
//! `routes/tenant-credentials.js`, which is not ported here.

use serde_json::{Value, json};

use crate::FactoryError;
use crate::credential_policy::{effective_model_scope, thread_run_binding};
use crate::ports::{
    CredentialScope, Deps, HydrationReport, Project, RunBinding, ScopeContext, SessionState,
    SourceSession, is_truthy,
};

/// The agent types whose model is set together with the session model.
const SUBAGENT_TYPES: [&str; 3] = ["explore", "plan", "execute"];

/// The session a default model is seeded into.
pub trait DefaultModelSession: SessionState {
    fn session_id(&self) -> &str;
    fn resource_id(&self) -> &str;
    /// `session.thread.getId()`; empty when the session has no thread.
    fn thread_id(&self) -> &str;
    /// Whether the session exposes `thread.firstUserMessage`.
    fn has_first_user_message(&self) -> bool;
    fn first_user_message(&self, thread_id: &str) -> Result<bool, FactoryError>;
    /// `session.model.get()`; empty when no model is set.
    fn current_model(&self) -> &str;
    fn switch_model(&mut self, model_id: &str) -> Result<(), FactoryError>;
    fn set_default_model(&mut self, model_id: &str);
    fn set_subagent_model(&mut self, model_id: &str, agent_type: &str) -> Result<(), FactoryError>;
}

/// `resolveTenantProviderDefaultModel`: the provider's default model for a tenant.
pub trait ProviderDefaults {
    fn resolve(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
        current_model: Option<&str>,
    ) -> Result<Option<String>, FactoryError>;
}

/// `primeTenantCredentialsForTenant`: loads a tenant's provider credentials.
pub trait TenantPriming {
    fn prime(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
    ) -> Result<(), FactoryError>;
}

/// The `factoryModelScope` string the session state records.
fn scope_name(scope: CredentialScope) -> &'static str {
    match scope {
        CredentialScope::User => "user",
        CredentialScope::Factory => "factory",
        CredentialScope::Hybrid => "hybrid",
    }
}

/// `hydrateSessionDefaultModel`. Failures never escape: each is recorded in the
/// returned warnings. A session whose identity could not be resolved, and that
/// had none before, is marked `user`-scoped so it cannot inherit a Factory default.
pub fn hydrate_session_default_model(
    session: &mut dyn DefaultModelSession,
    deps: &Deps<'_>,
    tenants: &dyn TenantPriming,
    providers: &dyn ProviderDefaults,
) -> HydrationReport {
    let mut report = HydrationReport::default();
    let values = session.values();
    if is_truthy(values.get("factoryProjectId")) || !session.has_first_user_message() {
        return report;
    }
    let had_identity = matches!(
        values.get("factoryModelScope"),
        Some(Value::String(scope)) if scope == "factory" || scope == "user"
    );
    let mut identity_resolved = false;
    if let Err(error) = hydrate(
        session,
        deps,
        tenants,
        providers,
        &mut identity_resolved,
        &mut report,
    ) {
        if !identity_resolved
            && !had_identity
            && let Err(write_error) = session.set(vec![
                ("factoryModelScope", Some(json!("user"))),
                ("factoryOwnerUserId", None),
            ])
        {
            report.warnings.push(write_error);
        }
        report.warnings.push(error);
    }
    report
}

/// The body of `hydrateSessionDefaultModel`'s `try` block. `identity_resolved`
/// records whether the identity was written, which decides fail-closed handling.
fn hydrate(
    session: &mut dyn DefaultModelSession,
    deps: &Deps<'_>,
    tenants: &dyn TenantPriming,
    providers: &dyn ProviderDefaults,
    identity_resolved: &mut bool,
    report: &mut HydrationReport,
) -> Result<(), FactoryError> {
    let session_id = session.session_id().to_owned();
    let thread_id = session.thread_id().to_owned();
    let Some(source) = deps.source_control.get_by_session_id(&session_id)? else {
        return clear_identity(session);
    };
    let Some(org_id) = source.org_id.as_deref() else {
        return clear_identity(session);
    };
    let Some((project, binding)) = owned_project(deps, &*session, &source, org_id)? else {
        return clear_identity(session);
    };
    let context = if binding.is_some() {
        ScopeContext::Run
    } else {
        ScopeContext::Session
    };
    let scope = effective_model_scope(project.model_scope, context);
    write_identity(session, org_id, &source.user_id, scope)?;
    *identity_resolved = true;
    tenants.prime(org_id, &source.user_id, scope)?;
    if binding.is_some() || (!thread_id.is_empty() && session.first_user_message(&thread_id)?) {
        return Ok(());
    }
    let personal = personal_default(
        deps,
        org_id,
        &source.user_id,
        scope,
        project.default_model_id,
    )?;
    let scoped_model = match personal {
        Some(model_id) => Some(model_id),
        None => provider_fallback(session, providers, report, org_id, &source.user_id, scope),
    };
    let Some(model_id) = scoped_model.filter(|model| !model.is_empty()) else {
        return Ok(());
    };
    session.set_default_model(&model_id);
    session.switch_model(&model_id)?;
    for agent_type in SUBAGENT_TYPES {
        session.set_subagent_model(&model_id, agent_type)?;
    }
    Ok(())
}

/// The project a session runs under: the run binding's project when one exists,
/// else the source's. `None` when the source has no project or the project is
/// missing or belongs to another organisation.
fn owned_project(
    deps: &Deps<'_>,
    session: &dyn DefaultModelSession,
    source: &SourceSession,
    org_id: &str,
) -> Result<Option<(Project, Option<RunBinding>)>, FactoryError> {
    let Some(source_project_id) = source
        .factory_project_id
        .as_deref()
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    let thread_id = session.thread_id();
    let binding = thread_run_binding(
        deps,
        org_id,
        session.resource_id(),
        session.session_id(),
        Some(thread_id),
    )?;
    let project_id = binding
        .as_ref()
        .map_or(source_project_id, |run| run.factory_project_id.as_str());
    let Some(project) = deps.projects.get_by_id(project_id)? else {
        return Ok(None);
    };
    if project.org_id.as_deref() != Some(org_id) {
        return Ok(None);
    }
    Ok(Some((project, binding)))
}

/// Writes the three identity keys the session was resolved under.
fn write_identity(
    session: &mut dyn DefaultModelSession,
    org_id: &str,
    user_id: &str,
    scope: CredentialScope,
) -> Result<(), FactoryError> {
    session.set(vec![
        ("factoryOrgId", Some(Value::String(org_id.to_owned()))),
        (
            "factoryModelScope",
            Some(Value::String(scope_name(scope).to_owned())),
        ),
        (
            "factoryOwnerUserId",
            Some(Value::String(user_id.to_owned())),
        ),
    ])
}

/// The personal default: a Factory-scoped session uses the project's default, any
/// other scope the user's stored personal default.
fn personal_default(
    deps: &Deps<'_>,
    org_id: &str,
    user_id: &str,
    scope: CredentialScope,
    project_default: Option<String>,
) -> Result<Option<String>, FactoryError> {
    if scope == CredentialScope::Factory {
        return Ok(project_default);
    }
    Ok(deps
        .model_defaults
        .get(org_id, user_id)?
        .and_then(|defaults| defaults.model_id))
}

/// The provider's default for the tenant. A failed lookup is recorded as a warning
/// and yields no model.
fn provider_fallback(
    session: &dyn DefaultModelSession,
    providers: &dyn ProviderDefaults,
    report: &mut HydrationReport,
    org_id: &str,
    user_id: &str,
    scope: CredentialScope,
) -> Option<String> {
    let current = Some(session.current_model()).filter(|model| !model.is_empty());
    match providers.resolve(org_id, user_id, scope, current) {
        Ok(model) => model,
        Err(error) => {
            report.warnings.push(error);
            None
        }
    }
}

/// `clearFactoryIdentity`: removes the three identity keys (JavaScript `undefined`).
fn clear_identity(session: &mut dyn DefaultModelSession) -> Result<(), FactoryError> {
    session.set(vec![
        ("factoryOrgId", None),
        ("factoryModelScope", None),
        ("factoryOwnerUserId", None),
    ])
}
