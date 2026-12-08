//! The outside world of the start coordinator: one call surface for every
//! port (source control, storage, controller, session, credentials, boards,
//! board engine, console), a thrown failure, and the constructor-time facts
//! the original reads from how the coordinator was built.

use serde_json::{Map, Value};

/// A thrown JavaScript error: its `name`, `message`, and own enumerable
/// properties (`code`, `sessionId`, `result`). `identity` names the thrown
/// object itself when one object is thrown more than once: the original
/// compares caught errors with `!==`.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub name: String,
    pub message: String,
    pub extra: Map<String, Value>,
    pub identity: Option<String>,
}

impl Failure {
    pub fn named(name: &str, message: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            message: message.into(),
            extra: Map::new(),
            identity: None,
        }
    }

    /// The same thrown object as every other failure carrying `identity`.
    pub fn with_identity(mut self, identity: &str) -> Self {
        self.identity = Some(identity.to_string());
        self
    }

    /// A plain `Error`.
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

    /// The error as the captures record a thrown error: name, message, own properties.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".into(), Value::String(self.name.clone()));
        map.insert("message".into(), Value::String(self.message.clone()));
        for (key, value) in &self.extra {
            map.insert(key.clone(), value.clone());
        }
        Value::Object(map)
    }

    /// The error as `console` receives it: name and message only.
    pub fn to_logged(&self) -> Value {
        serde_json::json!({ "name": self.name, "message": self.message })
    }
}

/// Every call the coordinator makes outside itself. `port` is the call's
/// name (`sourceControl.connections.get`, `session.state.set`,
/// `console.warn`, …); `args` is its argument as the original passed it: the
/// single argument itself, or an array for several or none. The answer is the
/// resolved value, `Null` for none; a rejection is the `Err`.
pub trait StartPorts {
    fn call(&self, port: &str, args: Value) -> Result<Value, Failure>;
}

/// How the coordinator was handed its source control.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceControlHandle {
    /// A function of the request that resolves the handle (or nothing).
    Factory,
    /// The handle itself.
    Handle { integration_id: String },
}

/// What the original read from its constructor arguments and the process.
#[derive(Debug, Clone, PartialEq)]
pub struct StartConfig {
    pub source_control: SourceControlHandle,
    pub has_projects: bool,
    pub has_model_defaults: bool,
    pub has_intake: bool,
    pub has_board_engine: bool,
    pub has_boards: bool,
    /// Default model per role (`contextModels`).
    pub context_models: Option<Map<String, Value>>,
    /// Whether the tenant credential resolver was registered.
    pub credentials_registered: bool,
    /// Providers allowed to run on the server's own credentials.
    pub deployment_providers: Vec<String>,
}

pub fn call_array(ports: &dyn StartPorts, port: &str, args: Vec<Value>) -> Result<Value, Failure> {
    ports.call(port, Value::Array(args))
}

/// `console.warn(message, data)`.
pub fn warn(ports: &dyn StartPorts, message: &str, data: Value) -> Result<(), Failure> {
    call_array(
        ports,
        "console.warn",
        vec![Value::String(message.to_string()), data],
    )
    .map(|_| ())
}
