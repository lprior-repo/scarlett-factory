use regex::{Regex, RegexBuilder};
use serde_json::Value;

pub(super) fn configured(agent: &Value, registry: &super::super::processor_registry::ProcessorRegistry) -> bool {
    let processors = &agent["inputProcessors"];
    let Some(steps) = processors.as_array().or_else(|| processors["steps"].as_array()) else { return false };
    !steps.is_empty() && steps.len() <= 16 && steps.iter().all(|entry| {
        let step = &entry["step"];
        entry["type"] == "step"
            && step["enabledPhases"] == serde_json::json!(["processInput"])
            && step["config"].is_object()
            && step["providerId"].as_str().is_some_and(|name| registry.resolve(name).is_some())
    })
}

pub(super) fn declared(agent: &Value) -> bool {
    let processors = &agent["inputProcessors"];
    processors.as_array().or_else(|| processors["steps"].as_array())
        .is_some_and(|steps| steps.iter().any(|entry| entry["step"]["providerId"] == "personal-data-filter"))
}

fn config_patterns(config: &Value) -> Option<Vec<Regex>> {
    let config = config.as_object()?;
    if config.len() != 1 { return None; }
    let patterns = config.get("patterns")?.as_array()?;
    if patterns.is_empty() || patterns.len() > 16 { return None; }
    patterns.iter().map(|value| {
        let text = value.as_str()?;
        if text.is_empty() || text.len() > 512 { return None; }
        RegexBuilder::new(text).size_limit(1024 * 1024).build().ok()
    }).collect()
}

pub(super) fn apply(agent: &mut Value, input: &mut Value, registry: &super::super::processor_registry::ProcessorRegistry) -> Result<(), ()> {
    let processors = agent["inputProcessors"].clone();
    let steps = processors.as_array().or_else(|| processors["steps"].as_array()).ok_or(())?;
    for entry in steps {
        let step = &entry["step"];
        let processor = registry.resolve(step["providerId"].as_str().ok_or(())?).ok_or(())?;
        let personal = step["providerId"] == "personal-data-filter";
        if personal { processor.run(&step["config"], &mut Value::Null)?; }
        for key in ["messages", "context"] {
            if let Some(value) = input.get_mut(key) {
                processor.run(&step["config"], value)?;
            }
        }
        if personal {
            for key in ["instructions", "requestContext"] {
                if let Some(value) = input.get_mut(key) {
                    filter_values(processor, &step["config"], value, 0)?;
                }
            }
            for key in ["instructions", "resolvedSkillInstructions"] {
                if let Some(value) = agent.get_mut(key) {
                    filter_values(processor, &step["config"], value, 0)?;
                }
            }
        }
    }
    Ok(())
}

fn filter_values(processor: &dyn super::super::processor_registry::Processor, config: &Value, value: &mut Value, depth: usize) -> Result<(), ()> {
    if depth > 64 { return Err(()); }
    match value {
        Value::String(_) => processor.run(config, value),
        Value::Array(items) => items.iter_mut().try_for_each(|item| filter_values(processor, config, item, depth + 1)),
        Value::Object(fields) => fields.values_mut().try_for_each(|item| filter_values(processor, config, item, depth + 1)),
        _ => Ok(()),
    }
}

pub(in crate::units) fn process(config: &Value, messages: &mut Value) -> Result<(), ()> {
    let patterns = config_patterns(config).ok_or(())?;
    filter_messages(messages, &patterns)
}

fn filter_messages(value: &mut Value, patterns: &[Regex]) -> Result<(), ()> {
    match value {
        Value::String(text) => mask(text, patterns),
        Value::Array(messages) => {
            for message in messages {
                match message {
                    Value::String(text) => mask(text, patterns),
                    Value::Object(fields) => {
                        let mut found = false;
                        for key in ["content", "parts"] {
                            let Some(content) = fields.get_mut(key) else { continue };
                            found = true;
                            match content {
                                Value::String(text) => mask(text, patterns),
                                Value::Array(parts) => for part in parts {
                                    if part["type"] != "text" { return Err(()); }
                                    let Some(Value::String(text)) = part.get_mut("text") else { return Err(()) };
                                    mask(text, patterns);
                                },
                                _ => return Err(()),
                            }
                        }
                        if !found { return Err(()); }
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
