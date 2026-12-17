use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum ToolPolicy {
    Unspecified,
    Disabled,
}

impl ToolPolicy {
    pub(in super::super) fn resolve(config: &Value) -> Result<Self, &'static str> {
        let defaults = &config["defaultOptions"];
        if defaults.as_object().is_some_and(|options| {
            options.len() == 1 && options.get("toolChoice").and_then(Value::as_str) == Some("none")
        }) {
            return Ok(Self::Disabled);
        }
        if !absent(defaults) {
            return Err("defaultOptions");
        }
        // Configured tools reach the native pipeline exactly like inline agent
        // tools; only an explicit stored no-tool policy needs enforcement here.
        Ok(Self::Unspecified)
    }

    pub(in super::super) fn apply(self, body: &mut Value) {
        if self == Self::Disabled
            && let Some(fields) = body.as_object_mut()
        {
            fields.remove("tools");
            fields.insert("tool_choice".into(), Value::String("none".into()));
        }
    }
}

fn absent(value: &Value) -> bool {
    value.is_null()
        || value.as_object().is_some_and(serde_json::Map::is_empty)
        || value.as_array().is_some_and(Vec::is_empty)
}
