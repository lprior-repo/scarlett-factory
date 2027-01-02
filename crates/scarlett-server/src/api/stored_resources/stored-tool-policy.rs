use serde_json::Value;

use super::super::agents::listing_name;

pub(in super::super) enum ToolSupport {
    TextOnly,
    NativeListings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum ToolPolicy {
    Unspecified,
    Disabled,
}

impl ToolPolicy {
    pub(in super::super) fn resolve(
        config: &Value,
        support: ToolSupport,
    ) -> Result<Self, &'static str> {
        let defaults = &config["defaultOptions"];
        let valid = defaults.as_object().is_some_and(|options| {
            options.iter().all(|(key, value)| match key.as_str() {
                "modelSettings" => value.as_object().is_some_and(|settings| {
                    settings.iter().all(|(key, value)| {
                        matches!(key.as_str(), "temperature" | "topP") && value.is_number()
                    })
                }),
                "toolChoice" => value.as_str() == Some("none"),
                "requireToolApproval" => matches!(support, ToolSupport::NativeListings) && value.is_boolean(),
                _ => false,
            })
        });
        if !absent(defaults) && !valid {
            return Err("defaultOptions");
        }
        if defaults["toolChoice"] == "none" {
            return Ok(Self::Disabled);
        }
        let tools = &config["tools"];
        if !absent(tools)
            && !(matches!(support, ToolSupport::NativeListings)
                && tools.as_object().is_some_and(|entries| {
                    entries
                        .values()
                        .all(|tool| tool["id"].as_str().and_then(listing_name).is_some())
                }))
        {
            return Err("tools");
        }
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
