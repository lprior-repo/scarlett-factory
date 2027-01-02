use super::{Config, Message, Prepared};
use scarlett_flow::limits::MAX_PAYLOAD_BYTES;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;

pub(super) fn apply<'a>(prepared: &mut Prepared<'a>, config: &'a Value, inputs: &[Value]) -> Result<(), &'static str> {
    let config = Config::deserialize(config).map_err(|_| "model_config")?;
    let Some(prompt) = config.prompt else { return Ok(()); };
    let Some(command) = prompt.strip_prefix('/') else { return Ok(()); };
    let end = command.find(char::is_whitespace).unwrap_or(command.len());
    let (name, arguments) = command.split_at(end);
    let Some(template) = config.skills.as_ref().and_then(|skills| skills.get(name)) else { return Ok(()); };
    let template = template.as_str().filter(|text| !text.trim().is_empty()).ok_or("model_config")?;
    let arguments = arguments.trim_start();
    let context = if inputs.is_empty() { None } else {
        Some(serde_json::to_string(inputs).map_err(|_| "model_config")?)
    };
    let contract = match (config.output_format, config.output_schema) {
        (_, Some(schema)) => Some(format!("Final output must match this JSON schema: {schema}")),
        (Some("json"), None) => Some("Final output must be valid JSON.".to_owned()),
        _ => None,
    };
    let occurrences = template.matches("$ARGUMENTS").count();
    let expansion_bound = occurrences.checked_mul(arguments.len()).and_then(|size| size.checked_add(template.len())).ok_or("model_config")?;
    if expansion_bound > MAX_PAYLOAD_BYTES { return Err("model_config"); }
    let expansion = template.replace("$ARGUMENTS", arguments);
    let mut segments = Vec::with_capacity(5);
    if let Some(context) = context { segments.push(format!("Workflow context: {context}")); }
    segments.push(expansion);
    if occurrences == 0 && !arguments.is_empty() { segments.push(arguments.to_owned()); }
    if let Some(input) = config.input { segments.push(input.to_owned()); }
    if let Some(contract) = contract { segments.push(contract); }
    let size = segments.iter().try_fold(0usize, |total, segment| total.checked_add(segment.len()).and_then(|n| n.checked_add(2))).ok_or("model_config")?;
    if size > MAX_PAYLOAD_BYTES { return Err("model_config"); }
    let expanded = segments.join("\n\n");
    if let Some(messages) = &mut prepared.messages {
        let index = usize::from(config.system.is_some());
        let message: &mut Message<'a> = messages.get_mut(index).ok_or("model_config")?;
        message.content = Cow::Owned(expanded);
        if config.input.is_some() { messages.pop(); }
    } else {
        prepared.input = expanded;
    }
    Ok(())
}
