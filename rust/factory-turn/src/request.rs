use std::cell::OnceCell;

use serde_json::Value;

use crate::FactoryError;
use crate::routed_model_defaults::RoutedRead;

pub trait Controller {
    fn session_id(&self) -> Option<&str>;
    fn resource_id(&self) -> Option<&str>;
    fn thread_id(&self) -> Option<&str>;
    fn state_factory_project_id(&self) -> Option<&str>;
    fn session_model_id(&self) -> Option<&str>;
    fn thread_setting(&self, key: &str) -> Result<Option<Value>, FactoryError>;
    fn set_thread_setting(&self, key: &str, value: Value) -> Result<(), FactoryError>;
}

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
