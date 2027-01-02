use serde_json::Value;

use super::factory_js_text::is_whitespace as js_space;
use super::factory_model_pack_input::{model_id, parse_fields};
use super::factory_projects::PackSet;

pub(crate) struct NewProject<'a> {
    pub(crate) name: &'a str,
    pub(crate) description: Option<&'a str>,
    pub(crate) default_model_id: Option<&'a str>,
    pub(crate) model_scope: &'a str,
}

impl<'a> NewProject<'a> {
    pub(super) fn parse(value: &'a Value) -> Option<Self> {
        let name = parse_name(value.get("name")?)?;
        let description = match value.get("description") {
            None => None,
            Some(value) => parse_description(value)?,
        };
        let default_model_id = match value.get("defaultModelId") {
            Some(value) => Some(model_id(Some(value)).ok()?),
            None => None,
        };
        let model_scope = match value.get("modelScope") {
            None => "hybrid",
            Some(value) => parse_model_scope(value)?,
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
        let name = fields
            .remove("name")
            .map(|value| parse_name(&value).map(str::to_owned));
        let description = fields.remove("description").map(|value| {
            parse_description(&value).map(|description| description.map(str::to_owned))
        });
        let model_scope = fields
            .remove("modelScope")
            .map(|value| parse_model_scope(&value).map(str::to_owned));
        let default_model_id = fields
            .remove("defaultModelId")
            .map(|value| model_id(Some(&value)).ok().map(str::to_owned));
        let packs = match (
            fields.remove("modelPacks"),
            fields.remove("defaultModelPackId"),
        ) {
            (None, None) => None,
            (Some(packs), Some(default)) => Some(parse_fields(Some(&packs), Some(&default)).ok()?),
            _ => return None,
        };

        let mut older_data = false;
        for field in [
            "autoRunEnabled",
            "autoApprovePlans",
            "reviewTestChecksEnabled",
            "selfReviewEnabled",
        ] {
            if let Some(value) = fields.remove(field) {
                value.as_bool()?;
                older_data = true;
            }
        }
        if !older_data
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

fn parse_name(value: &Value) -> Option<&str> {
    let name = bounded_text(value, 200)?;
    (!name.is_empty()).then_some(name)
}

fn bounded_text(value: &Value, max: usize) -> Option<&str> {
    let value = value.as_str()?.trim_matches(js_space);
    if value.contains('\0') {
        return None;
    }
    (value.len() <= max || value.chars().take(max + 1).count() <= max).then_some(value)
}

fn parse_description(value: &Value) -> Option<Option<&str>> {
    if value.is_null() {
        return Some(None);
    }
    let description = bounded_text(value, 2000)?;
    Some((!description.is_empty()).then_some(description))
}

fn parse_model_scope(value: &Value) -> Option<&str> {
    match value.as_str()? {
        scope @ ("factory" | "user" | "hybrid") => Some(scope),
        _ => None,
    }
}
