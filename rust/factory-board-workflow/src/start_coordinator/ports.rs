use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub name: String,
    pub message: String,
    pub extra: Box<Map<String, Value>>,
    pub identity: Option<u32>,
}

impl Failure {
    pub fn named(name: &str, message: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            message: message.into(),
            extra: Box::default(),
            identity: None,
        }
    }

    pub fn with_identity(mut self, identity: u32) -> Self {
        self.identity = Some(identity);
        self
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::named("Error", message)
    }

    pub fn type_error(message: impl Into<String>) -> Self {
        Self::named("TypeError", message)
    }

    pub fn with(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".into(), Value::String(self.name.clone()));
        map.insert("message".into(), Value::String(self.message.clone()));
        for (key, value) in self.extra.iter() {
            map.insert(key.clone(), value.clone());
        }
        Value::Object(map)
    }

    pub fn to_logged(&self) -> Value {
        serde_json::json!({ "name": self.name, "message": self.message })
    }
}

pub trait StartPorts {
    fn call(&self, port: &str, args: Value) -> Result<Value, Failure>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceControlHandle {
    Factory,
    Handle { integration_id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StartConfig {
    pub source_control: SourceControlHandle,
    pub has_projects: bool,
    pub has_model_defaults: bool,
    pub has_intake: bool,
    pub has_board_engine: bool,
    pub has_boards: bool,
    pub context_models: Option<Map<String, Value>>,
    pub credentials_registered: bool,
    pub deployment_providers: Vec<String>,
}

pub fn call_array(ports: &dyn StartPorts, port: &str, args: Vec<Value>) -> Result<Value, Failure> {
    ports.call(port, Value::Array(args))
}

pub fn warn(ports: &dyn StartPorts, message: &str, data: Value) -> Result<(), Failure> {
    call_array(
        ports,
        "console.warn",
        vec![Value::String(message.to_string()), data],
    )
    .map(|_| ())
}
