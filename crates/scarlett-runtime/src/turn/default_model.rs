
use crate::turn::FactoryError;
use crate::turn::ports::{
    CredentialScope, SessionState,
    };

pub trait DefaultModelSession: SessionState {
    fn session_id(&self) -> &str;
    fn resource_id(&self) -> &str;
    fn thread_id(&self) -> &str;
    fn has_first_user_message(&self) -> bool;
    fn first_user_message(&self, thread_id: &str) -> Result<bool, FactoryError>;
    fn current_model(&self) -> &str;
    fn switch_model(&mut self, model_id: &str) -> Result<(), FactoryError>;
    fn set_default_model(&mut self, model_id: &str);
    fn set_subagent_model(&mut self, model_id: &str, agent_type: &str) -> Result<(), FactoryError>;
}

pub trait ProviderDefaults {
    fn resolve(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
        current_model: Option<&str>,
    ) -> Result<Option<String>, FactoryError>;
}

pub trait TenantPriming {
    fn prime(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
    ) -> Result<(), FactoryError>;
}
