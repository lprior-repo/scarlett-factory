//! Validation and normalization shared by Factory and personal model packs.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::factory_js_text::{is_whitespace, json_type};
use super::factory_projects::{PackSet, THINKING_LEVELS};

fn expected(kind: &str, value: Option<&Value>) -> String {
    format!(
        "Invalid input: expected {kind}, received {}",
        json_type(value)
    )
}

fn text(value: Option<&Value>) -> Result<&str, String> {
    value
        .and_then(Value::as_str)
        .ok_or_else(|| expected("string", value))
}

fn array(value: Option<&Value>) -> Result<&[Value], String> {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| expected("array", value))
}

pub(super) fn model_id(value: Option<&Value>) -> Result<&str, String> {
    let id = text(value)?.trim_matches(is_whitespace);
    if id.len() > 256 && id.chars().take(257).count() > 256 {
        return Err("Too big: expected string to have <=256 characters".into());
    }
    match id.split_once('/') {
        Some((provider, model))
            if !provider.is_empty()
                && !provider.contains(is_whitespace)
                && model.chars().next().is_some_and(|c| !is_whitespace(c))
                && !model.contains(['\n', '\r', '\u{2028}', '\u{2029}']) =>
        {
            Ok(id)
        }
        _ => Err("Use a provider/model ID, e.g. \"anthropic/claude-opus-5.5\"".into()),
    }
}

pub(super) fn parse(value: &Value) -> Result<PackSet, String> {
    if !value.is_object() {
        return Err(expected("object", Some(value)));
    }
    parse_fields(value.get("modelPacks"), value.get("defaultModelPackId"))
}

pub(super) fn parse_fields(
    packs: Option<&Value>,
    default: Option<&Value>,
) -> Result<PackSet, String> {
    let packs = array(packs)?;
    let normalized = packs
        .iter()
        .map(parse_pack)
        .collect::<Result<Vec<_>, _>>()?;
    if packs.len() > 8 {
        return Err("There can be at most 8 packs".into());
    }
    let default = match default {
        Some(Value::Null) => None,
        value => Some(text(value)?),
    };
    let mut ids = HashSet::with_capacity(normalized.len());
    if normalized.iter().any(|pack| !ids.insert(pack.id)) {
        return Err("Two packs cannot share an ID".into());
    }
    let mut names = HashSet::with_capacity(normalized.len());
    if normalized
        .iter()
        .any(|pack| !names.insert(pack.name.to_lowercase()))
    {
        return Err("Two packs cannot share a name".into());
    }
    if normalized.is_empty() {
        if default.is_some() {
            return Err("There is no default pack when there are no packs".into());
        }
    } else if !default.is_some_and(|id| ids.contains(id)) {
        return Err("The default pack must be one of the packs".into());
    }
    Ok(PackSet {
        packs: Value::Array(normalized.into_iter().map(Pack::into_json).collect()),
        default_id: json!(default),
    })
}

struct Pack<'a> {
    id: &'a str,
    name: &'a str,
    models: Vec<(&'a str, &'a str)>,
}

impl Pack<'_> {
    fn into_json(self) -> Value {
        let models: Vec<_> = self
            .models
            .into_iter()
            .map(|(model, level)| json!({"modelId": model, "thinkingLevel": level}))
            .collect();
        json!({"id": self.id, "name": self.name, "models": models})
    }
}

fn parse_pack(value: &Value) -> Result<Pack<'_>, String> {
    if !value.is_object() {
        return Err(expected("object", Some(value)));
    }
    let id = text(value.get("id"))?;
    if !(1..=64).contains(&id.len())
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("A pack ID is 1 to 64 letters, digits, \"-\" or \"_\"".into());
    }
    let name = text(value.get("name"))?.trim_matches(is_whitespace);
    if name.is_empty() {
        return Err("A pack needs a name".into());
    }
    if name.len() > 40 && name.chars().take(41).count() > 40 {
        return Err("A pack name is at most 40 characters".into());
    }
    let models = array(value.get("models"))?;
    let models = models
        .iter()
        .map(|value| {
            if !value.is_object() {
                return Err(expected("object", Some(value)));
            }
            let model = model_id(value.get("modelId"))?;
            let level = value
                .get("thinkingLevel")
                .and_then(Value::as_str)
                .filter(|level| THINKING_LEVELS.contains(level))
                .ok_or_else(|| {
                    r#"Invalid option: expected one of "off"|"low"|"medium"|"high"|"xhigh"|"max""#
                        .to_owned()
                })?;
            Ok((model, level))
        })
        .collect::<Result<Vec<_>, String>>()?;
    match models.len() {
        0 => return Err("A pack needs at least one model".into()),
        1..=4 => {}
        _ => return Err("A pack holds at most 4 models".into()),
    }
    let mut ids = HashSet::with_capacity(models.len());
    if models.iter().any(|(id, _)| !ids.insert(*id)) {
        return Err("A pack cannot list the same model twice".into());
    }
    Ok(Pack { id, name, models })
}
