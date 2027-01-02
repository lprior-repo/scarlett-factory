use serde_json::{Map, Value, json};

use super::Evaluation;
use crate::contracts::workflow_mapping_template::{
    MappingValue, TemplateContext, resolve_template, traverse_mapping_path,
};

pub fn evaluate(context: Evaluation<'_>, entry: &Value, input: &Value) -> Result<Value, String> {
    let raw = entry
        .get("mapConfig")
        .ok_or_else(|| "Mapping has no mapConfig".to_owned())?;
    let Value::String(text) = raw else {
        return Err("mapConfig must be a JSON-encoded object".to_owned());
    };
    let map_config = serde_json::from_str::<Value>(text)
        .map_err(|error| format!("Invalid mapConfig JSON: {error}"))?;
    let config = map_config
        .as_object()
        .ok_or_else(|| "mapConfig must decode to an object".to_owned())?;
    let mut mapped = Map::with_capacity(config.len());
    for (field, source) in config {
        mapped.insert(field.clone(), map_source(context, source, input)?);
    }
    Ok(Value::Object(mapped))
}

fn map_source(context: Evaluation<'_>, source: &Value, input: &Value) -> Result<Value, String> {
    if let Some(value) = source.get("value") {
        return Ok(value.clone());
    }
    if let Some(path) = source.get("requestContextPath").and_then(Value::as_str) {
        return mapping_path(Some(context.request_context), path, "request context");
    }
    if let Some(path) = source.get("path").and_then(Value::as_str) {
        if source.get("initData").and_then(Value::as_bool) == Some(true) {
            return mapping_path(Some(context.init_data), path, "workflow input");
        }
        if let Some(step) = source.get("step") {
            let id = match step {
                Value::String(id) => context
                    .step_results
                    .get_key_value(id)
                    .filter(|(_, result)| !result.is_null())
                    .map(|(id, _)| id.as_str()),
                Value::Array(ids) => {
                    if !ids.iter().all(Value::is_string) {
                        return Err("Step mapping source ids must all be strings".to_owned());
                    }
                    ids.iter().filter_map(Value::as_str).find(|id| {
                        context
                            .step_results
                            .get(*id)
                            .is_some_and(|result| !result.is_null())
                    })
                }
                _ => {
                    return Err("Step mapping source must be a step id or array of ids".to_owned());
                }
            };
            let Some(id) = id else {
                return Err("No referenced step has produced a result".to_owned());
            };
            return mapping_path(context.step_results.get(id), path, "step result");
        }
        return Err("Path mapping must select initData or a preceding step".to_owned());
    }
    if source.get("initData").is_some()
        && source.get("initData").and_then(Value::as_bool) != Some(true)
    {
        return Err("initData mapping source must be the boolean true".to_owned());
    }
    if let Some(template) = source.get("template").and_then(Value::as_str) {
        let empty = Map::new();
        let request_context = match context.request_context.as_object() {
            Some(object) => object,
            None => &empty,
        };
        return resolve_template(
            template,
            TemplateContext {
                input_data: Some(input),
                init_data: Some(context.init_data),
                state: Some(context.state),
                request_context,
            },
            context.step_results,
        )
        .map(Value::String)
        .map_err(|error| error.to_string());
    }
    Err("Unknown mapping source".to_owned())
}

fn mapping_path(root: Option<&Value>, path: &str, label: &str) -> Result<Value, String> {
    let value = traverse_mapping_path(root, path, label)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Path {path} is missing from {label}"))?;
    Ok(match value {
        MappingValue::Borrowed(value) => value.clone(),
        MappingValue::ArrayLength(length) => json!(length),
    })
}
