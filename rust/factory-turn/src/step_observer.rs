use serde_json::Value;

pub trait StepObserver {
    fn event(&self, event: &Value);
}

pub struct NoObserver;

impl StepObserver for NoObserver {
    fn event(&self, _event: &Value) {}
}
