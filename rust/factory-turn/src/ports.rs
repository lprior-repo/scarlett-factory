//! Records read from storage, and the narrow traits the turn logic reads them
//! through. Each trait is named after the `deps` member it stands for in the
//! original (`deps.sourceControl`, `deps.projects`, `deps.modelDefaults`,
//! `deps.workItems`); the storage adapters live outside this crate.

use serde_json::{Map, Value};

use crate::FactoryError;
use crate::model_packs::ModelPack;
use crate::request::RequestContext;

/// A credential scope: whose provider credentials a run is billed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialScope {
    User,
    Factory,
    Hybrid,
}

/// Where a scope is being resolved: a session's own policy or a run's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeContext {
    Session,
    Run,
}

/// The account a provider credential is read for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    pub org_id: Option<String>,
    pub user_id: String,
    pub credential_scope: CredentialScope,
}

/// A source-control session row (the fields the policy reads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSession {
    pub org_id: Option<String>,
    pub user_id: String,
    pub is_private: bool,
    pub factory_project_id: Option<String>,
}

/// A Factory project row (the fields the policy and defaults read).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub org_id: Option<String>,
    pub default_model_id: Option<String>,
    pub model_scope: CredentialScope,
    pub default_thinking_level: String,
    pub model_packs: Vec<ModelPack>,
    pub default_model_pack_id: Option<String>,
}

/// A thread's durable run binding to a Factory project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunBinding {
    pub factory_project_id: String,
}

/// The identity a run binding is looked up by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRef {
    pub org_id: String,
    pub resource_id: String,
    pub session_id: String,
    pub thread_id: String,
}

/// A user's personal model defaults row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonalDefaults {
    pub thinking_level: Option<String>,
    /// The user's default model (`modelId`), when one is set.
    pub model_id: Option<String>,
    pub model_packs: Vec<ModelPack>,
    pub default_model_pack_id: Option<String>,
}

/// The session's mutable state map: `session.state.get()` and `set()`.
pub trait SessionState {
    fn values(&self) -> &Map<String, Value>;
    /// Writes `updates` into the state; `None` removes the key (JavaScript `undefined`).
    fn set(&mut self, updates: Vec<(&'static str, Option<Value>)>) -> Result<(), FactoryError>;
}

/// The failures the original logs with `console.warn`, in the order they occurred.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HydrationReport {
    pub warnings: Vec<FactoryError>,
}

/// JavaScript truthiness for a state value.
pub fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

pub trait SourceControl {
    fn get_by_session_id(&self, session_id: &str) -> Result<Option<SourceSession>, FactoryError>;
}

pub trait Projects {
    fn get_by_id(&self, id: &str) -> Result<Option<Project>, FactoryError>;
}

pub trait WorkItems {
    fn find_run_binding_by_thread(
        &self,
        thread: &ThreadRef,
    ) -> Result<Option<RunBinding>, FactoryError>;
}

pub trait ModelDefaults {
    fn ensure_ready(&self) -> Result<(), FactoryError>;
    fn get(&self, org_id: &str, user_id: &str) -> Result<Option<PersonalDefaults>, FactoryError>;
}

/// A stored provider credential, by its type (`api_key`, or an OAuth type).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCredential {
    pub credential_type: String,
}

/// A tenant's credential store, read by stored credential id (`store.get`).
pub trait CredentialStore {
    fn get(&self, credential_id: &str) -> Result<Option<StoredCredential>, FactoryError>;
}

/// `resolveTenantFromRequestContext` and `resolveCredentialStore` of
/// `@mastra/code-sdk/agents/credential-resolver`. A `None` store means local
/// mode or no store registered for the tenant.
pub trait CredentialAuthority {
    type Store: CredentialStore;

    fn tenant(&self, ctx: &RequestContext<'_>) -> Result<Option<Tenant>, FactoryError>;
    fn store(&self, ctx: &RequestContext<'_>) -> Result<Option<Self::Store>, FactoryError>;
}

/// The dependencies a turn's policy and routing read through.
pub struct Deps<'a> {
    pub source_control: &'a dyn SourceControl,
    pub projects: &'a dyn Projects,
    pub work_items: &'a dyn WorkItems,
    pub model_defaults: &'a dyn ModelDefaults,
}
