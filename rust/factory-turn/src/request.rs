//! The request context and controller view a session turn runs under.
//! Mirrors the `requestContext.get("user")` / `get("controller")` keys the
//! original reads; the controller also carries the thread-setting store.

use std::cell::OnceCell;

use serde_json::Value;

use crate::FactoryError;
use crate::routed_model_defaults::RoutedRead;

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
///
/// The routed model defaults are read once per context and shared by every
/// later caller, as the original's per-request `WeakMap` does.
pub struct RequestContext<'a> {
    pub user: Option<&'a Value>,
    pub controller: Option<&'a dyn Controller>,
    pub(crate) routed_read: OnceCell<RoutedRead>,
}

impl<'a> RequestContext<'a> {
    pub fn new(user: Option<&'a Value>, controller: Option<&'a dyn Controller>) -> Self {
        Self {
            user,
            controller,
            routed_read: OnceCell::new(),
        }
    }
}
