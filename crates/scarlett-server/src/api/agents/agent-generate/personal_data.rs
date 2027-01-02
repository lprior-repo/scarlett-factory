use regex::{Regex, RegexBuilder};
use serde_json::Value;

pub(super) fn configured(agent: &Value) -> bool {
    patterns(agent).is_some()
}

fn patterns(agent: &Value) -> Option<Vec<Regex>> {
    let processors = &agent["inputProcessors"];
    let steps = processors.as_array().or_else(|| processors["steps"].as_array())?;
    let [entry] = steps.as_slice() else { return None };
    let step = &entry["step"];
    let config = step["config"].as_object()?;
    if entry["type"] != "step" || step["providerId"] != "personal-data-filter"
        || step["enabledPhases"] != serde_json::json!(["processInput"])
        || config.len() != 1
    {
        return None;
    }
    let patterns = config.get("patterns")?.as_array()?;
    if patterns.is_empty() || patterns.len() > 16 { return None; }
    patterns.iter().map(|value| {
        let text = value.as_str()?;
        if text.is_empty() || text.len() > 512 { return None; }
        RegexBuilder::new(text).size_limit(1024 * 1024).build().ok()
    }).collect()
}

pub(super) fn apply(agent: &Value, input: &mut Value) -> Result<(), ()> {
    let Some(patterns) = patterns(agent) else { return Ok(()) };
    for key in ["messages", "context"] {
        if let Some(value) = input.get_mut(key) {
            filter_messages(value, &patterns)?;
        }
    }
    Ok(())
}

fn filter_messages(value: &mut Value, patterns: &[Regex]) -> Result<(), ()> {
    match value {
        Value::String(text) => mask(text, patterns),
        Value::Array(messages) => {
            for message in messages {
                match message {
                    Value::String(text) => mask(text, patterns),
                    Value::Object(fields) => {
                        let key = if fields.contains_key("content") { "content" } else { "parts" };
                        let content = fields.get_mut(key);
                        match content {
                            Some(Value::String(text)) => mask(text, patterns),
                            Some(Value::Array(parts)) => for part in parts {
                                if part["type"] != "text" { return Err(()); }
                                let Some(Value::String(text)) = part.get_mut("text") else { return Err(()) };
                                mask(text, patterns);
                            },
                            _ => return Err(()),
                        }
                    }
                    _ => return Err(()),
                }
            }
        }
        Value::Null => {}
        _ => return Err(()),
    }
    Ok(())
}

fn mask(text: &mut String, patterns: &[Regex]) {
    for pattern in patterns {
        if let std::borrow::Cow::Owned(masked) = pattern.replace_all(text.as_str(), "[REDACTED]") {
            *text = masked;
        }
    }
}
