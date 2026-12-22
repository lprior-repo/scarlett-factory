use serde_json::{Map, Value};

use crate::turn::FactoryError;
use crate::turn::model_packs::ModelPack;
use crate::turn::request::RequestContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialScope {
    User,
    Factory,
    Hybrid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeContext {
    Session,
    Run,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    pub org_id: Option<String>,
    pub user_id: String,
    pub credential_scope: CredentialScope,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSession {
    pub org_id: Option<String>,
    pub user_id: String,
    pub is_private: bool,
    pub factory_project_id: Option<String>,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunBinding {
    pub factory_project_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRef {
    pub org_id: String,
    pub resource_id: String,
    pub session_id: String,
    pub thread_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonalDefaults {
    pub thinking_level: Option<String>,
    pub model_id: Option<String>,
    pub model_packs: Vec<ModelPack>,
    pub default_model_pack_id: Option<String>,
}

pub trait SessionState {
    fn values(&self) -> &Map<String, Value>;
    fn set(&mut self, updates: Vec<(&'static str, Option<Value>)>) -> Result<(), FactoryError>;
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct HydrationReport {
    pub warnings: Vec<FactoryError>,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCredential {
    pub credential_type: String,
}

pub trait CredentialStore {
    fn get(&self, credential_id: &str) -> Result<Option<StoredCredential>, FactoryError>;
}

pub trait CredentialAuthority {
    type Store: CredentialStore;

    fn tenant(&self, ctx: &RequestContext<'_>) -> Result<Option<Tenant>, FactoryError>;
    fn store(&self, ctx: &RequestContext<'_>) -> Result<Option<Self::Store>, FactoryError>;
}

pub struct Deps<'a> {
    pub source_control: &'a dyn SourceControl,
    pub projects: &'a dyn Projects,
    pub work_items: &'a dyn WorkItems,
    pub model_defaults: &'a dyn ModelDefaults,
}
