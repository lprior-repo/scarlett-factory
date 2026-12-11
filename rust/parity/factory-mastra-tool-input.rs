//! Native port of the original's `validateToolInput` pipeline
//! (`@mastra/core/dist/tool-Z3bykc1m.js:339-644`): null normalisation, stringified-JSON coercion,
//! null stripping at the failing paths, retry, and the 200 `{error, message, validationErrors}`
//! body. Issues follow zod v4 (`Invalid input: expected T, received R`, non-aborting `min` issues,
//! `refine` only when no aborting issue exists) for the object schemas declared by each tool.

use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// A value as the original sees it. `Undefined` appears only where null stripping leaves a hole
/// in an array (`stripNullishValuesAtPaths` returns `undefined` for those elements).
#[derive(Clone, Debug)]
pub(super) enum Js {
    Undefined,
    Null,
    Bool,
    Number,
    String(String),
    Array(Vec<Js>),
    Object(Vec<(String, Js)>),
}

/// A zod schema node: the kinds the native tools declare.
pub(super) enum Ty {
    /// `z.string()`, with `.min(1)` when `min_one`.
    Str { min_one: bool },
    /// `z.enum([...])`.
    Enum(&'static [&'static str]),
    /// `z.array(item)`.
    Array(&'static Ty),
    /// `z.object({...})`.
    Object(&'static [Field]),
}

/// One key of a `z.object`; `optional` accepts an absent (undefined) value only.
pub(super) struct Field {
    pub(super) name: &'static str,
    pub(super) ty: Ty,
    pub(super) optional: bool,
}

/// `.refine(holds, { message })` on the root object.
pub(super) struct Refine {
    pub(super) message: &'static str,
    pub(super) holds: fn(&Js) -> bool,
}

/// A tool's root `z.object`, with its optional root refinement.
pub(super) struct Schema {
    pub(super) fields: &'static [Field],
    pub(super) refine: Option<Refine>,
}

#[derive(Debug)]
struct Issue {
    path: Vec<String>,
    message: String,
    /// zod marks every issue aborting except `min` checks; a refinement runs only without one.
    aborting: bool,
}

impl Issue {
    fn new(path: &[String], message: String, aborting: bool) -> Self {
        Self {
            path: path.to_vec(),
            message,
            aborting,
        }
    }

    fn invalid_type(expected: &str, value: &Js, path: &[String]) -> Self {
        Self::new(
            path,
            format!(
                "Invalid input: expected {expected}, received {}",
                value.received()
            ),
            true,
        )
    }
}

impl Js {
    fn from_value(value: &Value) -> Self {
        match value {
            Value::Null => Js::Null,
            Value::Bool(_) => Js::Bool,
            Value::Number(_) => Js::Number,
            Value::String(text) => Js::String(text.clone()),
            Value::Array(items) => Js::Array(items.iter().map(Js::from_value).collect()),
            Value::Object(map) => Js::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), Js::from_value(value)))
                    .collect(),
            ),
        }
    }

    /// zod's `getParsedType` name, used in `received …` messages.
    fn received(&self) -> &'static str {
        match self {
            Js::Undefined => "undefined",
            Js::Null => "null",
            Js::Bool => "boolean",
            Js::Number => "number",
            Js::String(_) => "string",
            Js::Array(_) => "array",
            Js::Object(_) => "object",
        }
    }

    pub(super) fn field(&self, name: &str) -> Option<&Js> {
        match self {
            Js::Object(entries) => entries
                .iter()
                .find(|(key, _)| key.as_str() == name)
                .map(|(_, value)| value),
            _ => None,
        }
    }
}

fn is_nullish(value: &Js) -> bool {
    matches!(value, Js::Null | Js::Undefined)
}

/// `input ?? {}` for an object root (`normalizeNullishInput`).
fn normalize_object(input: Js) -> Js {
    if is_nullish(&input) {
        Js::Object(Vec::new())
    } else {
        input
    }
}

fn check(ty: &Ty, value: &Js, path: &mut Vec<String>, issues: &mut Vec<Issue>) {
    match ty {
        Ty::Str { min_one } => match value {
            Js::String(text) => {
                if *min_one && text.is_empty() {
                    issues.push(Issue::new(
                        path,
                        "Too small: expected string to have >=1 characters".to_owned(),
                        false,
                    ));
                }
            }
            _ => issues.push(Issue::invalid_type("string", value, path)),
        },
        Ty::Enum(options) => match value {
            Js::String(text) if options.contains(&text.as_str()) => {}
            _ => {
                let quoted: Vec<String> = options
                    .iter()
                    .map(|option| format!("\"{option}\""))
                    .collect();
                issues.push(Issue::new(
                    path,
                    format!("Invalid option: expected one of {}", quoted.join("|")),
                    true,
                ));
            }
        },
        Ty::Array(item) => match value {
            Js::Array(items) => {
                for (index, element) in items.iter().enumerate() {
                    path.push(index.to_string());
                    check(item, element, path, issues);
                    path.pop();
                }
            }
            _ => issues.push(Issue::invalid_type("array", value, path)),
        },
        Ty::Object(fields) => match value {
            Js::Object(_) => {
                let undefined = Js::Undefined;
                for field in *fields {
                    let child = value.field(field.name).unwrap_or(&undefined);
                    if field.optional && matches!(child, Js::Undefined) {
                        continue;
                    }
                    path.push(field.name.to_owned());
                    check(&field.ty, child, path, issues);
                    path.pop();
                }
            }
            _ => issues.push(Issue::invalid_type("object", value, path)),
        },
    }
}

/// `safeValidate` for the root schema: the issues in zod's order, empty when the input passes.
fn validate(schema: &Schema, input: &Js) -> Vec<Issue> {
    let mut issues = Vec::new();
    check(
        &Ty::Object(schema.fields),
        input,
        &mut Vec::new(),
        &mut issues,
    );
    if let Some(refine) = &schema.refine
        && !issues.iter().any(|issue| issue.aborting)
        && !(refine.holds)(input)
    {
        issues.push(Issue::new(&[], refine.message.to_owned(), true));
    }
    issues
}

/// JavaScript's `String.prototype.trim` whitespace set (includes U+FEFF, excludes U+0085).
fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// The coerced value for one top-level field: a string holding a JSON array or object is parsed
/// when the field's schema is that array or object (`coerceStringifiedJsonValues`).
fn coerced_field(fields: &[Field], key: &str, value: &Js) -> Option<Js> {
    let Js::String(text) = value else {
        return None;
    };
    let field = fields.iter().find(|field| field.name == key)?;
    let opening = match field.ty {
        Ty::Array(_) => '[',
        Ty::Object(_) => '{',
        _ => return None,
    };
    if !text
        .trim_start_matches(is_js_whitespace)
        .starts_with(opening)
    {
        return None;
    }
    let parsed: Value = serde_json::from_str(text).ok()?;
    Some(Js::from_value(&parsed))
}

/// `coerceStringifiedJsonValues`: `Some` only when at least one field was replaced.
fn coerce(fields: &[Field], input: &Js) -> Option<Js> {
    let Js::Object(entries) = input else {
        return None;
    };
    let replaced: Vec<(usize, Js)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, (key, value))| {
            coerced_field(fields, key, value).map(|parsed| (index, parsed))
        })
        .collect();
    if replaced.is_empty() {
        return None;
    }
    let mut result = entries.clone();
    for (index, parsed) in replaced {
        if let Some(entry) = result.get_mut(index) {
            entry.1 = parsed;
        }
    }
    Some(Js::Object(result))
}

fn child_path(current: &str, key: &str) -> String {
    if current.is_empty() {
        key.to_owned()
    } else {
        format!("{current}.{key}")
    }
}

/// `stripNullishValues`: drops nullish object members, keeps `null` array elements.
fn strip_nullish(input: &Js) -> Js {
    match input {
        Js::Null | Js::Undefined => Js::Undefined,
        Js::Array(items) => Js::Array(
            items
                .iter()
                .map(|item| match item {
                    Js::Null => Js::Null,
                    other => strip_nullish(other),
                })
                .collect(),
        ),
        Js::Object(entries) => Js::Object(
            entries
                .iter()
                .filter(|(_, value)| !is_nullish(value))
                .map(|(key, value)| (key.clone(), strip_nullish(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `stripNullishValuesAtPaths`: nullish values only at the given dotted paths are removed (object
/// members) or turned into holes (array elements).
fn strip_at_paths(input: &Js, paths: &BTreeSet<String>, current: &str) -> Js {
    match input {
        Js::Null | Js::Undefined => {
            if paths.contains(current) {
                Js::Undefined
            } else {
                input.clone()
            }
        }
        Js::Array(items) => Js::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    strip_at_paths(item, paths, &child_path(current, &index.to_string()))
                })
                .collect(),
        ),
        Js::Object(entries) => Js::Object(
            entries
                .iter()
                .filter_map(|(key, value)| {
                    let field_path = child_path(current, key);
                    if is_nullish(value) && paths.contains(&field_path) {
                        None
                    } else {
                        Some((key.clone(), strip_at_paths(value, paths, &field_path)))
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn child<'a>(node: &'a Js, segment: &str) -> Option<&'a Js> {
    match node {
        Js::Object(entries) => entries
            .iter()
            .find(|(key, _)| key.as_str() == segment)
            .map(|(_, value)| value),
        Js::Array(items) => segment
            .parse::<usize>()
            .ok()
            .and_then(|index| items.get(index)),
        _ => None,
    }
}

/// `getValueAtPath` followed by the nullish test: a missing key reads as `undefined`, and a path
/// through a non-object is not a value at all (so it does not count).
fn nullish_at(root: &Js, path: &[String]) -> bool {
    let mut current = Some(root);
    for segment in path {
        let node = match current {
            Some(node) if matches!(node, Js::Object(_) | Js::Array(_)) => node,
            _ => return false,
        };
        current = child(node, segment);
    }
    match current {
        None => true,
        Some(value) => is_nullish(value),
    }
}

/// `Array.prototype.join`-style path label; the empty path is `root`.
fn path_label(path: &[String]) -> String {
    let joined = path.join(".");
    if joined.is_empty() {
        "root".to_owned()
    } else {
        joined
    }
}

/// `buildFormattedErrors`: root issues in `errors`, nested ones under `fields` by path.
#[derive(Default)]
struct Formatted {
    errors: Vec<String>,
    fields: Vec<(String, Formatted)>,
}

impl Formatted {
    fn insert(&mut self, path: &[String], message: &str) {
        let Some((key, rest)) = path.split_first() else {
            self.errors.push(message.to_owned());
            return;
        };
        self.child_mut(key).insert(rest, message);
    }

    fn child_mut(&mut self, key: &str) -> &mut Formatted {
        if let Some(position) = self.fields.iter().position(|(name, _)| name == key) {
            return &mut self.fields[position].1;
        }
        self.fields.push((key.to_owned(), Formatted::default()));
        let last = self.fields.len() - 1;
        &mut self.fields[last].1
    }

    fn to_value(&self) -> Value {
        let fields: Map<String, Value> = self
            .fields
            .iter()
            .map(|(name, node)| (name.clone(), node.to_value()))
            .collect();
        json!({"errors": self.errors, "fields": fields})
    }
}

fn is_js_index(key: &str) -> Option<u32> {
    let canonical = key == "0"
        || (!key.starts_with('0')
            && !key.is_empty()
            && key.bytes().all(|byte| byte.is_ascii_digit()));
    if !canonical {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
}

/// Object members in `JSON.stringify` order: array-index keys ascending, then the rest in
/// insertion order.
fn js_key_order(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indexed: Vec<(u32, &String, &Value)> = Vec::new();
    let mut named: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in map {
        match is_js_index(key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(named)
        .collect()
}

/// `Number.prototype.toString` for a finite double.
fn js_number(number: f64) -> String {
    if number == 0.0 {
        return "0".to_owned();
    }
    let magnitude = number.abs();
    if (1e-6..1e21).contains(&magnitude) {
        return format!("{number}");
    }
    let scientific = format!("{number:e}");
    match scientific.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => scientific,
    }
}

fn js_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if u32::from(ch) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

fn newline_indent(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// `JSON.stringify(value, null, 2)`.
fn js_json_pretty(value: &Value, depth: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            out.push_str(&number.as_f64().map_or_else(|| "null".to_owned(), js_number))
        }
        Value::String(text) => js_string(text, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline_indent(out, depth + 1);
                js_json_pretty(item, depth + 1, out);
            }
            newline_indent(out, depth);
            out.push(']');
        }
        Value::Object(map) => {
            let entries = js_key_order(map);
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline_indent(out, depth + 1);
                js_string(key, out);
                out.push_str(": ");
                js_json_pretty(item, depth + 1, out);
            }
            newline_indent(out, depth);
            out.push('}');
        }
    }
}

/// `truncateForLogging(input)`: the first 200 UTF-16 units of the pretty JSON, marked when cut.
fn truncate_for_logging(raw: &Value) -> String {
    let mut text = String::new();
    js_json_pretty(raw, 0, &mut text);
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= 200 {
        return text;
    }
    let head = units.get(..200).unwrap_or(&units);
    format!("{}... (truncated)", String::from_utf16_lossy(head))
}

fn validation_error_body(tool_id: &str, issues: &[Issue], raw: &Value) -> Value {
    let lines: Vec<String> = issues
        .iter()
        .map(|issue| format!("- {}: {}", path_label(&issue.path), issue.message))
        .collect();
    let message = format!(
        "Tool input validation failed for {tool_id}. Please fix the following errors and try again:\n{}\n\nProvided arguments: {}",
        lines.join("\n"),
        truncate_for_logging(raw)
    );
    let mut formatted = Formatted::default();
    for issue in issues {
        formatted.insert(&issue.path, &issue.message);
    }
    json!({"error": true, "message": message, "validationErrors": formatted.to_value()})
}

/// The original's answer when `raw` fails `schema`: `Some(body)` is the 200 validation error, and
/// `None` means the input passes and the tool body runs.
pub(super) fn validation_error(tool_id: &str, schema: &Schema, raw: &Value) -> Option<Value> {
    let raw_js = Js::from_value(raw);
    let normalized = normalize_object(raw_js.clone());
    let mut issues = validate(schema, &normalized);
    if issues.is_empty() {
        return None;
    }
    let coerced = coerce(schema.fields, &normalized);
    if let Some(coerced_input) = &coerced {
        let coerced_issues = validate(schema, coerced_input);
        if coerced_issues.is_empty() {
            return None;
        }
        issues = coerced_issues;
    }
    let current = coerced.as_ref().unwrap_or(&normalized);
    let failing: BTreeSet<String> = issues
        .iter()
        .filter(|issue| !issue.path.is_empty() && nullish_at(current, &issue.path))
        .map(|issue| issue.path.join("."))
        .filter(|path| !path.is_empty())
        .collect();
    let stripped = if failing.is_empty() {
        strip_nullish(coerced.as_ref().unwrap_or(&raw_js))
    } else {
        strip_at_paths(current, &failing, "")
    };
    let retry = validate(schema, &normalize_object(stripped));
    if retry.is_empty() {
        return None;
    }
    let final_issues = if failing.is_empty() { issues } else { retry };
    Some(validation_error_body(tool_id, &final_issues, raw))
}

#[cfg(test)]
mod tests {
    use super::{Field, Schema, Ty, js_number, truncate_for_logging, validation_error};
    use serde_json::{Value, json};

    const NAME_FIELDS: &[Field] = &[
        Field {
            name: "name",
            ty: Ty::Str { min_one: true },
            optional: false,
        },
        Field {
            name: "note",
            ty: Ty::Str { min_one: false },
            optional: true,
        },
    ];
    const NAME_SCHEMA: Schema = Schema {
        fields: NAME_FIELDS,
        refine: None,
    };

    #[test]
    fn null_on_optional_field_is_stripped_and_retried() {
        assert!(validation_error("t", &NAME_SCHEMA, &json!({"name": "a", "note": null})).is_none());
    }

    #[test]
    fn required_field_reports_zod_messages_and_root_label() {
        let body = validation_error("t", &NAME_SCHEMA, &json!([])).unwrap_or(Value::Null);
        assert_eq!(
            body["message"],
            json!(
                "Tool input validation failed for t. Please fix the following errors and try again:\n- root: Invalid input: expected object, received array\n\nProvided arguments: []"
            )
        );
        assert_eq!(
            body["validationErrors"]["errors"],
            json!(["Invalid input: expected object, received array"])
        );
    }

    #[test]
    fn js_number_matches_number_to_string() {
        assert_eq!(js_number(1.0), "1");
        assert_eq!(js_number(1e21), "1e+21");
        assert_eq!(js_number(1.5e-7), "1.5e-7");
        assert_eq!(js_number(-0.0), "0");
    }

    #[test]
    fn truncation_counts_utf16_units_and_marks_the_cut() {
        let long = json!({"text": "x".repeat(300)});
        assert!(truncate_for_logging(&long).ends_with("... (truncated)"));
        assert_eq!(truncate_for_logging(&json!({})), "{}");
    }
}
