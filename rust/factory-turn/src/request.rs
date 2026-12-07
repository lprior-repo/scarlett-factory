//! The request context and controller view a session turn runs under.
//! Mirrors the `requestContext.get("user")` / `get("controller")` keys the
//! original reads; the controller also carries the thread-setting store.

use serde_json::Value;

use crate::FactoryError;

/// A turn's controller: session/thread identity, session state and model,
/// and the thread-setting store.
pub trait Controller {
    fn session_id(&self) -> Option<&str>;
    fn resource_id(&self) -> Option<&str>;
    fn thread_id(&self) -> Option<&str>;
    /// `controller.getState()?.factoryProjectId`, if set.
    fn state_factory_project_id(&self) -> Option<&str>;
    /// `controller.session?.modelId`, if set.
    fn session_model_id(&self) -> Option<&str>;
    fn thread_setting(&self, key: &str) -> Result<Option<Value>, FactoryError>;
    fn set_thread_setting(&self, key: &str, value: Value) -> Result<(), FactoryError>;
}

/// A request context: the raw `user` value (absent when anonymous) and the
/// controller (absent when the turn has none).
pub struct RequestContext<'a> {
    pub user: Option<&'a Value>,
    pub controller: Option<&'a dyn Controller>,
}
