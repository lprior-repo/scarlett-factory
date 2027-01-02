use serde_json::{Map, Value};

use super::AgentProvider;
use scarlett_runtime::turn::turn_wire::WireKind;

pub(super) fn resolved(input: &Value, agent: &Value) -> Option<Value> {
    let defaults = agent
        .pointer("/defaultOptions/modelSettings")
        .and_then(Value::as_object);
    let requested = input.get("modelSettings").and_then(Value::as_object);
    if defaults.is_none() && requested.is_none() {
        return None;
    }
    let mut settings = Map::new();
    for source in [defaults, requested].into_iter().flatten() {
        settings.extend(
            source
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    Some(Value::Object(settings))
}

pub(super) fn apply(input: &Value, agent: &Value, provider: AgentProvider, body: &mut Value) {
    let Some(settings) = resolved(input, agent) else {
        return;
    };
    let Some(fields) = body.as_object_mut() else {
        return;
    };
    for (source, destination) in [("temperature", "temperature"), ("topP", "top_p")] {
        if let Some(value) = settings.get(source).filter(|value| value.is_number()) {
            fields.insert(destination.to_owned(), value.clone());
        }
    }
    if matches!(provider, AgentProvider::Native(WireKind::Anthropic))
        && settings.get("temperature").is_some_and(Value::is_number)
        && settings.get("topP").is_some_and(Value::is_number)
    {
        fields.remove("top_p");
    }
}
