//! Interpret mapping templates over JSON workflow inputs, state, and step results.

use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;
use std::fmt::{Display, Formatter, Write as _};

use crate::{js_whitespace, workflow_projection::array_index};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MappingValue<'a> {
    Borrowed(&'a Value),
    ArrayLength(usize),
}
const NAMESPACES: [&str; 5] = [
    "inputData",
    "initData",
    "state",
    "requestContext",
    "stepResults",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError(String);

impl Display for TemplateError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for TemplateError {}

#[derive(Debug, Clone, Copy)]
pub struct TemplateContext<'a> {
    pub input_data: Option<&'a Value>,
    pub init_data: Option<&'a Value>,
    pub state: Option<&'a Value>,
    pub request_context: &'a Map<String, Value>,
}

/// Validates syntax in the mapping-template DSL without evaluating expressions.
pub fn validate_template(template: &str) -> Result<(), TemplateError> {
    for (index, (_, _, expression)) in placeholders(template).enumerate() {
        let index = index + 1;
        let prefix = describe_placeholder(template, index, expression);
        if expression.is_empty() || expression.trim_matches(js_whitespace) != expression {
            return Err(TemplateError(format!(
                "{prefix} has empty or whitespace-padded contents. Use ${{<scope>.<path>}} with no surrounding whitespace."
            )));
        }
        let (scope, rest) = split_scope(expression);
        if scope == "stepResults" {
            if rest.split('.').next().is_none_or(str::is_empty) {
                return Err(TemplateError(format!(
                    "{prefix} must be of the form ${{stepResults.<stepId>}} or ${{stepResults.<stepId>.<path>}}."
                )));
            }
            continue;
        }
        if scope == "requestContext" {
            if rest.is_empty() {
                return Err(TemplateError(format!(
                    "{prefix} requires a request-context key — use ${{requestContext.<key>}}."
                )));
            }
            continue;
        }
        if NAMESPACES.contains(&scope) {
            continue;
        }
        return Err(TemplateError(format!(
            "{prefix} references unknown namespace \"{scope}\". Use one of: {}.",
            NAMESPACES.join(", ")
        )));
    }
    Ok(())
}

/// Returns step IDs in placeholder order, skipping malformed empty IDs as upstream does.
pub fn collect_template_step_ids(template: &str) -> Vec<&str> {
    placeholders(template)
        .filter_map(|(_, _, expression)| {
            let (scope, rest) = split_scope(expression);
            if scope != "stepResults" {
                return None;
            }
            rest.split('.').next().filter(|step_id| !step_id.is_empty())
        })
        .collect()
}

/// Whether a template contains a placeholder in the state namespace.
pub fn template_reads_state(template: &str) -> bool {
    placeholders(template).any(|(_, _, expression)| split_scope(expression).0 == "state")
}

/// Resolves placeholders using only the mapping-template DSL's five data scopes.
pub fn resolve_template(
    template: &str,
    context: TemplateContext<'_>,
    step_outputs: &BTreeMap<String, Value>,
) -> Result<String, TemplateError> {
    let mut output = String::with_capacity(template.len());
    let mut cursor = 0;
    for (index, (start, end, expression)) in placeholders(template).enumerate() {
        output.push_str(&template[cursor..start]);
        let ordinal = index + 1;
        resolve_placeholder(
            &mut output,
            expression,
            template,
            ordinal,
            context,
            step_outputs,
        )?;
        cursor = end;
    }
    output.push_str(&template[cursor..]);
    Ok(output)
}

/// Traverses a dotted object/array path; empty and dot paths return the root.
pub fn traverse_mapping_path<'a>(
    root: Option<&'a Value>,
    path: &str,
    error_label: &str,
) -> Result<Option<MappingValue<'a>>, TemplateError> {
    if path.is_empty() || path == "." {
        return Ok(root.map(MappingValue::Borrowed));
    }
    path.split('.')
        .try_fold(root.map(MappingValue::Borrowed), |value, part| {
            let Some(current) = value else {
                return Err(invalid_path(path, error_label));
            };
            match current {
                MappingValue::Borrowed(Value::Object(object)) => {
                    Ok(object.get(part).map(MappingValue::Borrowed))
                }
                MappingValue::Borrowed(Value::Array(array)) if part == "length" => {
                    Ok(Some(MappingValue::ArrayLength(array.len())))
                }
                MappingValue::Borrowed(Value::Array(array)) => Ok(array_index(part)
                    .and_then(|index| array.get(index as usize))
                    .map(MappingValue::Borrowed)),
                _ => Err(invalid_path(path, error_label)),
            }
        })
}

fn resolve_placeholder(
    output: &mut String,
    expression: &str,
    template: &str,
    index: usize,
    context: TemplateContext<'_>,
    step_outputs: &BTreeMap<String, Value>,
) -> Result<(), TemplateError> {
    let (scope, rest) = split_scope(expression);
    let label = describe_placeholder(template, index, expression);
    let value = match scope {
        "inputData" => traverse_mapping_path(context.input_data, rest, &label)?,
        "initData" => traverse_mapping_path(context.init_data, rest, &label)?,
        "state" => traverse_mapping_path(context.state, rest, &label)?,
        "requestContext" => context
            .request_context
            .get(rest)
            .map(MappingValue::Borrowed),
        "stepResults" => {
            let (step_id, sub_path) = rest.split_once('.').map_or((rest, ""), |pair| pair);
            let step_result = step_outputs.get(step_id);
            if step_result.is_none_or(Value::is_null) {
                return Err(TemplateError(format!(
                    "{label} references stepResults.{step_id} but step \"{step_id}\" has no successful output (not run yet, not registered, failed, or produced no output)."
                )));
            }
            traverse_mapping_path(step_result, sub_path, &label)?
        }
        _ => {
            return Err(TemplateError(format!(
                "{label} references unknown namespace \"{scope}\". Use one of: {}.",
                NAMESPACES.join(", ")
            )));
        }
    };
    match value {
        None | Some(MappingValue::Borrowed(Value::Null)) => {}
        Some(MappingValue::Borrowed(Value::String(text))) => output.push_str(text),
        Some(MappingValue::Borrowed(value)) => write_js_json(output, value),
        Some(MappingValue::ArrayLength(length)) => {
            let _ = write!(output, "{length}");
        }
    }
    Ok(())
}

fn write_js_json(output: &mut String, value: &Value) {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(true) => output.push_str("true"),
        Value::Bool(false) => output.push_str("false"),
        Value::Number(number) => write_js_number(output, number),
        Value::String(text) => write_json_string(output, text),
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                write_js_json(output, item);
            }
            output.push(']');
        }
        Value::Object(object) => {
            let index_order = |key: &str| array_index(key).unwrap_or(u32::MAX);
            if object.keys().map(|key| index_order(key)).is_sorted() {
                write_json_fields(output, object.iter());
            } else {
                let mut indexed: Vec<_> = object
                    .iter()
                    .filter_map(|(key, value)| array_index(key).map(|index| (index, key, value)))
                    .collect();
                indexed.sort_unstable_by_key(|(index, _, _)| *index);
                write_json_fields(
                    output,
                    indexed
                        .into_iter()
                        .map(|(_, key, value)| (key, value))
                        .chain(object.iter().filter(|(key, _)| array_index(key).is_none())),
                );
            }
        }
    }
}

fn write_json_fields<'a>(
    output: &mut String,
    fields: impl IntoIterator<Item = (&'a String, &'a Value)>,
) {
    output.push('{');
    for (index, (key, value)) in fields.into_iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        write_json_string(output, key);
        output.push(':');
        write_js_json(output, value);
    }
    output.push('}');
}

fn write_json_string(output: &mut String, text: &str) {
    output.push('"');
    let mut start = 0;
    for (offset, character) in text.char_indices() {
        let escape = match character {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\u{8}' => "\\b",
            '\u{c}' => "\\f",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            '\u{0}'..='\u{1f}' => {
                output.push_str(&text[start..offset]);
                let _ = write!(output, "\\u{:04x}", u32::from(character));
                start = offset + 1;
                continue;
            }
            _ => continue,
        };
        output.push_str(&text[start..offset]);
        output.push_str(escape);
        start = offset + 1;
    }
    output.push_str(&text[start..]);
    output.push('"');
}

fn write_js_number(output: &mut String, number: &Number) {
    match number.as_f64() {
        Some(0.0) => output.push('0'),
        Some(value) => output.push_str(ryu_js::Buffer::new().format(value)),
        None => output.push_str(&number.to_string()),
    }
}

fn split_scope(expression: &str) -> (&str, &str) {
    expression
        .split_once('.')
        .map_or((expression, ""), |pair| pair)
}

fn describe_placeholder(template: &str, index: usize, expression: &str) -> String {
    format!("Template placeholder #{index} (${{{expression}}}) in '{template}'")
}

fn invalid_path(path: &str, error_label: &str) -> TemplateError {
    TemplateError(format!("Invalid path {path} in {error_label}"))
}

fn placeholders(template: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        let start = cursor + template[cursor..].find("${")?;
        let body_start = start + 2;
        let close = body_start + template[body_start..].find('}')?;
        cursor = close + 1;
        Some((start, cursor, &template[body_start..close]))
    })
}
