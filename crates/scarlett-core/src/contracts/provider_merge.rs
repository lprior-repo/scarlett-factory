use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeError {
    InvalidModels { provider: String },
}
impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidModels { provider } => {
                write!(f, "provider {provider} has a non-string models list")
            }
        }
    }
}

impl std::error::Error for MergeError {}

#[derive(Debug, Default)]
pub struct MergedRegistry {
    pub providers: Map<String, Value>,
    pub models: Map<String, Value>,
    pub attachment: Map<String, Value>,
    pub temperature: Map<String, Value>,
    pub structured_output: Map<String, Value>,
    pub reasoning: Map<String, Value>,
    pub failed_gateways: Vec<String>,
}

pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
