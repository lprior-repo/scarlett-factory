use std::collections::BTreeMap;

use scarlett_flow::yaml_guard::{self, Document};
use serde_json::Value;

use super::{VersionError, validate_path};

const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_PROMPT_REFERENCES: usize = 128;

pub(in crate::api_runs) fn freeze(
    path: &str,
    source: String,
    mut load: impl FnMut(&str) -> Result<Option<String>, VersionError>,
) -> Result<String, VersionError> {
    if !source.contains("prompt_file") {
        return Ok(source);
    }
    let Document {
        mut value,
        locations,
    } = yaml_guard::parse(&source).map_err(|error| VersionError::InvalidYaml {
        path: path.to_owned(),
        source: error,
    })?;
    let Some(nodes) = value.get_mut("nodes").and_then(Value::as_object_mut) else {
        return Ok(source);
    };
    let mut prompts = BTreeMap::<String, String>::new();
    let mut expanded = source.len();
    for (name, node) in nodes {
        let is_model = node.get("step").and_then(Value::as_str) == Some("model");
        let Some(config) = node.get_mut("config").and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(reference) = config.shift_remove("prompt_file") else {
            continue;
        };
        let location = format!("/nodes/{}/config/prompt_file", name.replace('~', "~0").replace('/', "~1"));
        let at = locations.get(&location);
        let invalid = |message: &str| VersionError::InvalidYaml {
            path: path.to_owned(),
            source: yaml_guard::Error {
                message: message.to_owned(),
                line: at.map_or(1, |at| at.line),
                column: at.map_or(1, |at| at.column),
            },
        };
        if !is_model || config.contains_key("prompt") {
            return Err(invalid("prompt_file requires a model step without an inline prompt"));
        }
        let file = reference.as_str().ok_or_else(|| invalid("prompt_file must be a path"))?;
        validate_path(file).map_err(|_| invalid("invalid prompt_file path"))?;
        if !prompts.contains_key(file) {
            if prompts.len() == MAX_PROMPT_REFERENCES {
                return Err(invalid("too many distinct prompt files"));
            }
            let text = load(file)?.ok_or_else(|| invalid("prompt_file is missing from the workflow version"))?;
            if text.len() > MAX_PROMPT_BYTES || text.trim().is_empty() || text.contains('\0') {
                return Err(invalid("prompt_file must be nonblank text within the prompt size limit"));
            }
            let literal = text.replace("${", "\\${").replace("}}", "\\}}");
            prompts.insert(file.to_owned(), literal);
        }
        let literal = prompts.get(file).ok_or_else(|| invalid("prompt_file is missing"))?;
        expanded = expanded.saturating_add(literal.len());
        if expanded > scarlett_flow::limits::MAX_WORKFLOW_BYTES {
            return Err(invalid("expanded workflow exceeds the size limit"));
        }
        config.insert("prompt".to_owned(), Value::String(literal.clone()));
    }
    if prompts.is_empty() {
        return Ok(source);
    }
    let frozen = serde_json::to_string(&value).map_err(|error| VersionError::Invalid(error.to_string()))?;
    if frozen.len() > scarlett_flow::limits::MAX_WORKFLOW_BYTES {
        return Err(VersionError::Invalid("expanded workflow exceeds the size limit".into()));
    }
    Ok(frozen)
}
