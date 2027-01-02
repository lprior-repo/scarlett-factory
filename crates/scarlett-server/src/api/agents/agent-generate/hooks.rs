use std::{future::Future, pin::Pin, sync::Arc};
use serde_json::Value;

pub(in crate::units) type StopFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

#[derive(Clone)]
pub(in crate::units) struct StopWhen(pub Arc<dyn Fn(Vec<Value>) -> StopFuture + Send + Sync>);

#[derive(Clone)]
pub(in crate::units) struct OnSuspended(pub Arc<dyn Fn(&str, &Value) + Send + Sync>);
