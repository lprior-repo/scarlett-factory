use serde_json::Value;

use super::super::factory_scarlett_api_agents::listing_name;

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
        if defaults.as_object().is_some_and(|options| {
            options.len() == 1 && options.get("toolChoice").and_then(Value::as_str) == Some("none")
        }) {
            return Ok(Self::Disabled);
        }
        let approvals = matches!(support, ToolSupport::NativeListings)
            && defaults.as_object().is_some_and(|options| {
                options.len() == 1 && defaults["requireToolApproval"].is_boolean()
            });
        if !absent(defaults) && !approvals {
            return Err("defaultOptions");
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
