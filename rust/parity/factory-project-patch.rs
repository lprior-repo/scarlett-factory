//! Request validation shared by project creation and settings edits.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::factory_js_text::is_whitespace as js_space;
use super::factory_projects::{PackSet, THINKING_LEVELS};

pub(super) struct NewProject<'a> {
    pub(super) name: &'a str,
    pub(super) description: Option<&'a str>,
    pub(super) default_model_id: Option<&'a str>,
    pub(super) model_scope: &'a str,
}

impl<'a> NewProject<'a> {
    pub(super) fn parse(value: &'a Value) -> Option<Self> {
        let name = bounded_text(value.get("name")?, 200)?;
        if name.is_empty() {
            return None;
        }
        let description = match value.get("description") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let text = bounded_text(value, 2000)?;
                (!text.is_empty()).then_some(text)
            }
        };
        let default_model_id = match value.get("defaultModelId") {
            Some(value) => Some(model_id(value)?),
            None => None,
        };
        let model_scope = match value.get("modelScope") {
            None => "hybrid",
            Some(value) => match value.as_str()? {
                scope @ ("factory" | "user" | "hybrid") => scope,
                _ => return None,
            },
        };
        Some(Self {
            name,
            description,
            default_model_id,
            model_scope,
        })
    }
}

pub(super) struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub model_scope: Option<String>,
    pub default_model_id: Option<String>,
    pub packs: Option<PackSet>,
}

impl ProjectPatch {
    pub fn parse(value: Value) -> Option<Self> {
        let Value::Object(mut fields) = value else {
            return None;
        };
        let name = fields.remove("name").map(|value| {
            let name = bounded_text(&value, 200)?;
            (!name.is_empty()).then(|| name.to_owned())
        });
        let description = fields.remove("description").map(|value| {
            if value.is_null() {
                return Some(None);
            }
            let description = bounded_text(&value, 2000)?;
            Some((!description.is_empty()).then(|| description.to_owned()))
        });
        let model_scope = fields.remove("modelScope").map(|value| match value {
            Value::String(scope) if matches!(scope.as_str(), "factory" | "user" | "hybrid") => {
                Some(scope)
            }
            _ => None,
        });
        let default_model_id = fields
            .remove("defaultModelId")
            .map(|value| model_id(&value).map(str::to_owned));
        let packs = match (
            fields.remove("modelPacks"),
            fields.remove("defaultModelPackId"),
        ) {
            (None, None) => None,
            (Some(packs), Some(default)) => Some(parse_packs(packs, default)?),
            _ => return None,
        };

        // These discontinued switches are validated for old clients but only touch updated_at.
        let mut legacy = false;
        for field in [
            "autoRunEnabled",
            "autoApprovePlans",
            "reviewTestChecksEnabled",
            "selfReviewEnabled",
        ] {
            if let Some(value) = fields.remove(field) {
                value.as_bool()?;
                legacy = true;
            }
        }
        if !legacy
            && name.is_none()
            && description.is_none()
            && model_scope.is_none()
            && default_model_id.is_none()
            && packs.is_none()
        {
            return None;
        }
        Some(Self {
            name: supplied(name)?,
            description: supplied(description)?,
            model_scope: supplied(model_scope)?,
            default_model_id: supplied(default_model_id)?,
            packs,
        })
    }
}

fn supplied<T>(field: Option<Option<T>>) -> Option<Option<T>> {
    match field {
        None => Some(None),
        Some(parsed) => parsed.map(Some),
    }
}

fn parse_packs(packs: Value, default_id: Value) -> Option<PackSet> {
    let source = packs.as_array()?;
    if source.len() > 8 || (source.is_empty() && !default_id.is_null()) {
        return None;
    }
    let mut ids = HashSet::with_capacity(source.len());
    let mut names = HashSet::with_capacity(source.len());
    let mut sanitized = Vec::with_capacity(source.len());
    for pack in source {
        let id = pack.get("id")?.as_str()?;
        if !(1..=64).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !ids.insert(id)
        {
            return None;
        }
        let name = bounded_text(pack.get("name")?, 40)?;
        if name.is_empty() || !names.insert(name.to_lowercase()) {
            return None;
        }
        let models = pack.get("models")?.as_array()?;
        if !(1..=4).contains(&models.len()) {
            return None;
        }
        let mut model_ids = HashSet::with_capacity(models.len());
        let mut normalized = Vec::with_capacity(models.len());
        for model in models {
            let id = model_id(model.get("modelId")?)?;
            let level = model.get("thinkingLevel")?.as_str()?;
            if !THINKING_LEVELS.contains(&level) || !model_ids.insert(id) {
                return None;
            }
            normalized.push(json!({"modelId": id, "thinkingLevel": level}));
        }
        sanitized.push(json!({"id": id, "name": name, "models": normalized}));
    }
    if !source.is_empty() && !ids.contains(default_id.as_str()?) {
        return None;
    }
    Some(PackSet {
        packs: Value::Array(sanitized),
        default_id,
    })
}

fn bounded_text(value: &Value, max: usize) -> Option<&str> {
    let value = value.as_str()?.trim_matches(js_space);
    (value.len() <= max || value.chars().take(max + 1).count() <= max).then_some(value)
}

fn model_id(value: &Value) -> Option<&str> {
    let id = bounded_text(value, 256)?;
    let (provider, model) = id.split_once('/')?;
    // The provider forbids JS whitespace; the model permits internal spaces and slash,
    // but its first and last characters must be non-space, and `.` forbids line terminators.
    if provider.is_empty()
        || provider.contains(js_space)
        || model.chars().next().is_none_or(js_space)
        || model.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
    {
        return None;
    }
    Some(id)
}
