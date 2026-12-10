//! Sees a step's stream events as the provider sends them, before the step is
//! read. The unary path passes [`NoObserver`].

use serde_json::Value;

/// Receives each raw stream event of a step, in arrival order.
pub trait StepObserver {
    fn event(&self, event: &Value);
}

/// Discards every event.
pub struct NoObserver;

impl StepObserver for NoObserver {
    fn event(&self, _event: &Value) {}
}
