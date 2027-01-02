//! Checks a JSON value against a JSON Schema and names every part that breaks it.
//!
//! Unlisted keywords (`format`, `title`, …) are treated as annotations.
use scarlett_core::domain::js_text::json_type_name;
use serde_json::{Map, Value};

/// Enough to fix a payload without letting a large one produce a huge answer.
const MAX_ISSUES: usize = 20;

pub(super) fn matches_schema(value: &Value, schema: &Value) -> bool {
    let mut check = Check::new(schema);
    check.value(value, schema, &mut String::new());
    check.issues.is_empty()
}

/// Every issue as `path: what is wrong`, with `path` starting at `root`.
pub(super) fn schema_issues(value: &Value, schema: &Value, root: &str) -> Vec<String> {
    let mut check = Check::new(schema);
    check.value(value, schema, &mut root.to_owned());
    check
        .issues
        .into_iter()
        .map(|(field, message)| format!("{field}: {message}"))
        .collect()
}

pub(super) fn request_context_issues(value: &Value, schema: &Value) -> Vec<Value> {
    let mut check = Check::new(schema);
    check.value(value, schema, &mut "requestContext".to_owned());
    check
        .issues
        .into_iter()
        .map(|(field, message)| serde_json::json!({"field":field,"message":message}))
        .collect()
}

const SCHEMA_KEYWORDS: [&str; 13] = [
    "not",
    "items",
    "additionalItems",
    "additionalProperties",
    "contains",
    "propertyNames",
    "if",
    "then",
    "else",
    "unevaluatedItems",
    "unevaluatedProperties",
    "contentSchema",
    "extends",
];
const SCHEMA_KEYWORD_LISTS: [&str; 4] = ["prefixItems", "allOf", "anyOf", "oneOf"];
const SCHEMA_KEYWORD_MAPS: [&str; 6] = [
    "properties",
    "patternProperties",
    "$defs",
    "definitions",
    "dependentSchemas",
    "dependencies",
];

fn push_schema<'a>(pending: &mut Vec<&'a Value>, schema: &'a Value) {
    match schema {
        Value::Array(schemas) => pending.extend(schemas),
        schema => pending.push(schema),
    }
}

pub(super) fn unsupported_schema_pattern(schema: &Value) -> Option<(&str, String)> {
    let mut pending = vec![schema];
    while let Some(schema) = pending.pop() {
        let Some(fields) = schema.as_object() else {
            continue;
        };
        if let Some(Value::String(pattern)) = fields.get("pattern")
            && let Err(error) = regex::Regex::new(pattern)
        {
            let text = error.to_string();
            let reason = text.lines().last().unwrap_or_default();
            return Some((pattern, reason.trim_start_matches("error: ").to_owned()));
        }
        for keyword in SCHEMA_KEYWORDS {
            if let Some(child) = fields.get(keyword) {
                push_schema(&mut pending, child);
            }
        }
        for keyword in SCHEMA_KEYWORD_LISTS {
            if let Some(Value::Array(schemas)) = fields.get(keyword) {
                pending.extend(schemas);
            }
        }
        for keyword in SCHEMA_KEYWORD_MAPS {
            if let Some(Value::Object(schemas)) = fields.get(keyword) {
                pending.extend(
                    schemas
                        .values()
                        .filter(|schema| !schema.is_array() || keyword != "dependencies"),
                );
            }
        }
    }
    None
}

struct Check<'a> {
    root: &'a Value,
    /// References followed without moving to a child value; meeting one again
    /// means the schema refers to itself forever.
    following: Vec<&'a str>,
    issues: Vec<(String, String)>,
}

impl<'a> Check<'a> {
    fn new(root: &'a Value) -> Self {
        Self {
            root,
            following: Vec::new(),
            issues: Vec::new(),
        }
    }

    fn fail(&mut self, path: &str, message: impl std::fmt::Display) {
        if self.issues.len() < MAX_ISSUES {
            self.issues.push((path.to_owned(), message.to_string()));
        }
    }

    fn accepts(&mut self, value: &Value, schema: &'a Value) -> bool {
        let outer = std::mem::take(&mut self.issues);
        self.value(value, schema, &mut String::new());
        std::mem::replace(&mut self.issues, outer).is_empty()
    }

    fn child(&mut self, value: &Value, schema: &'a Value, path: &mut String, key: &str) {
        let length = path.len();
        path.push_str(key);
        let following = std::mem::take(&mut self.following);
        self.value(value, schema, path);
        self.following = following;
        path.truncate(length);
    }

    fn value(&mut self, value: &Value, schema: &'a Value, path: &mut String) {
        let schema = match schema {
            Value::Object(schema) => schema,
            Value::Bool(true) => return,
            Value::Bool(false) => return self.fail(path, "is not allowed"),
            _ => return self.fail(path, "has a schema that is not an object"),
        };
        if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
            self.reference(value, reference, path);
        }
        if let Some(kind) = schema.get("type")
            && !has_type(value, kind)
        {
            let expected = match kind {
                Value::Array(kinds) => kinds
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" or "),
                kind => kind.as_str().unwrap_or("a known type").to_owned(),
            };
            return self.fail(
                path,
                format_args!("expected {expected}, received {}", json_type_name(value)),
            );
        }
        if let Some(expected) = schema.get("const")
            && !equal(expected, value)
        {
            self.fail(path, format_args!("must equal {expected}"));
        }
        if let Some(allowed) = schema.get("enum")
            && !allowed
                .as_array()
                .is_some_and(|allowed| allowed.iter().any(|allowed| equal(allowed, value)))
        {
            self.fail(path, format_args!("must be one of {allowed}"));
        }
        self.combined(value, schema, path);
        match value {
            Value::String(text) => self.text(text, schema, path),
            Value::Number(number) => {
                if let Some(number) = number.as_f64() {
                    self.number(number, schema, path);
                }
            }
            Value::Object(object) => self.object(object, schema, path),
            Value::Array(items) => self.array(items, schema, path),
            Value::Null | Value::Bool(_) => {}
        }
    }

    fn reference(&mut self, value: &Value, reference: &'a str, path: &mut String) {
        let target = reference
            .strip_prefix('#')
            .and_then(|pointer| self.root.pointer(pointer));
        let Some(target) = target else {
            return self.fail(
                path,
                format_args!("schema reference {reference} was not found"),
            );
        };
        if self.following.contains(&reference) {
            return self.fail(
                path,
                format_args!("schema reference {reference} never ends"),
            );
        }
        self.following.push(reference);
        self.value(value, target, path);
        self.following.pop();
    }

    fn combined(&mut self, value: &Value, schema: &'a Map<String, Value>, path: &mut String) {
        if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
            for schema in all {
                self.value(value, schema, path);
            }
        }
        if let Some(any) = schema.get("anyOf").and_then(Value::as_array)
            && !any.iter().any(|schema| self.accepts(value, schema))
        {
            self.fail(path, "matches none of the allowed shapes");
        }
        if let Some(one) = schema.get("oneOf").and_then(Value::as_array) {
            let matching = one
                .iter()
                .filter(|schema| self.accepts(value, schema))
                .count();
            if matching != 1 {
                self.fail(
                    path,
                    format_args!(
                        "must match exactly one of the allowed shapes, matches {matching}"
                    ),
                );
            }
        }
        if let Some(not) = schema.get("not")
            && self.accepts(value, not)
        {
            self.fail(path, "matches a shape that is not allowed");
        }
    }

    fn text(&mut self, text: &str, schema: &Map<String, Value>, path: &str) {
        let length = text.chars().count();
        self.size(
            length,
            schema,
            ["minLength", "maxLength"],
            "characters",
            path,
        );
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
            match regex::Regex::new(pattern) {
                Ok(regex) if regex.is_match(text) => {}
                Ok(_) => self.fail(path, format_args!("must match the pattern {pattern}")),
                Err(_) => self.fail(
                    path,
                    format_args!("schema pattern {pattern} is not supported"),
                ),
            }
        }
    }

    fn number(&mut self, number: f64, schema: &Map<String, Value>, path: &str) {
        let limit = |key: &str| schema.get(key).and_then(Value::as_f64);
        if let Some(limit) = limit("minimum").filter(|limit| number < *limit) {
            self.fail(path, format_args!("must be at least {limit}"));
        }
        if let Some(limit) = limit("maximum").filter(|limit| number > *limit) {
            self.fail(path, format_args!("must be at most {limit}"));
        }
        if let Some(limit) = limit("exclusiveMinimum").filter(|limit| number <= *limit) {
            self.fail(path, format_args!("must be more than {limit}"));
        }
        if let Some(limit) = limit("exclusiveMaximum").filter(|limit| number >= *limit) {
            self.fail(path, format_args!("must be less than {limit}"));
        }
        if let Some(step) = limit("multipleOf") {
            // 0.3 / 0.1 is not exactly 3, so allow for rounding.
            let steps = number / step;
            if step <= 0.0 || (steps - steps.round()).abs() > 1e-9 * steps.abs().max(1.0) {
                self.fail(path, format_args!("must be a multiple of {step}"));
            }
        }
    }

    fn object(
        &mut self,
        object: &Map<String, Value>,
        schema: &'a Map<String, Value>,
        path: &mut String,
    ) {
        self.size(
            object.len(),
            schema,
            ["minProperties", "maxProperties"],
            "properties",
            path,
        );
        for key in schema
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !object.contains_key(key) {
                self.fail(&format!("{path}.{key}"), "is required");
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        let additional = schema.get("additionalProperties");
        for (key, child) in object {
            if let Some(schema) = properties
                .and_then(|properties| properties.get(key))
                .or(additional)
            {
                self.child(child, schema, path, &format!(".{key}"));
            }
        }
    }

    fn array(&mut self, items: &[Value], schema: &'a Map<String, Value>, path: &mut String) {
        self.size(items.len(), schema, ["minItems", "maxItems"], "items", path);
        // Older drafts list positional schemas under `items`, newer ones under `prefixItems`.
        let (positional, rest) = match schema.get("items") {
            Some(Value::Array(positional)) => {
                (positional.as_slice(), schema.get("additionalItems"))
            }
            rest => (
                schema
                    .get("prefixItems")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice),
                rest,
            ),
        };
        for (index, item) in items.iter().enumerate() {
            if let Some(schema) = positional.get(index).or(rest) {
                self.child(item, schema, path, &format!("[{index}]"));
            }
        }
        if schema.get("uniqueItems") == Some(&Value::Bool(true))
            && items
                .iter()
                .enumerate()
                .any(|(index, item)| items.iter().take(index).any(|earlier| equal(earlier, item)))
        {
            self.fail(path, "must not repeat an item");
        }
    }

    fn size(
        &mut self,
        size: usize,
        schema: &Map<String, Value>,
        [minimum, maximum]: [&str; 2],
        unit: &str,
        path: &str,
    ) {
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        let limit = |key: &str| schema.get(key).and_then(Value::as_u64);
        if let Some(limit) = limit(minimum).filter(|limit| size < *limit) {
            self.fail(path, format_args!("must have at least {limit} {unit}"));
        }
        if let Some(limit) = limit(maximum).filter(|limit| size > *limit) {
            self.fail(path, format_args!("must have at most {limit} {unit}"));
        }
    }
}

fn has_type(value: &Value, kind: &Value) -> bool {
    match kind {
        Value::Array(kinds) => kinds.iter().any(|kind| has_type(value, kind)),
        Value::String(kind) => match kind.as_str() {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => false,
        },
        _ => false,
    }
}

/// JSON Schema equality: `1` and `1.0` are the same number.
fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            a == b || (a.as_f64() == b.as_f64() && (a.is_f64() || b.is_f64()))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| equal(a, b)))
        }
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_ISSUES, matches_schema, schema_issues, unsupported_schema_pattern};
    use serde_json::json;

    #[test]
    fn unsupported_pattern_inside_a_property_schema_is_reported() {
        let schema = json!({
            "type":"object",
            "properties":{
                "default":{"type":"string","pattern":"(?=x)"},
                "kind":{"type":"string"}
            }
        });
        let (pattern, reason) =
            unsupported_schema_pattern(&schema).expect("pattern is under properties.default");
        assert_eq!(pattern, "(?=x)");
        assert!(!reason.is_empty(), "{reason}");
    }

    #[test]
    fn literal_values_that_hold_pattern_data_are_not_schemas() {
        let schema = json!({
            "type":"object",
            "properties":{
                "kind":{
                    "type":"object",
                    "properties":{"value":{"type":"string"}},
                    "const":{"pattern":"(?=a)"},
                    "default":{"pattern":"(?=b)","enum":["("],"examples":[{"pattern":"("}]},
                    "enum":[{"pattern":"(?=c)"}],
                    "examples":[{"pattern":"(?=d)"}]
                }
            }
        });
        assert_eq!(unsupported_schema_pattern(&schema), None);
        let annotated = json!({
            "x-literal":{"pattern":"(?=e)"},
            "dependencies":{"a":["pattern"],"b":["default"]}
        });
        assert_eq!(unsupported_schema_pattern(&annotated), None);
        let dependency_schema = json!({"dependencies":{"a":{"pattern":"(?=f)"}}});
        assert_eq!(
            unsupported_schema_pattern(&dependency_schema).map(|(pattern, _)| pattern),
            Some("(?=f)")
        );
    }

    #[test]
    fn schema_valued_keywords_are_traversed_at_every_depth() {
        for schema in [
            json!({"$defs":{"node":{"pattern":"(?=x)"}}}),
            json!({"definitions":{"node":{"pattern":"(?=x)"}}}),
            json!({"allOf":[{"type":"string"},{"pattern":"(?=x)"}]}),
            json!({"anyOf":[{"pattern":"(?=x)"}]}),
            json!({"oneOf":[{"pattern":"(?=x)"}]}),
            json!({"prefixItems":[{"pattern":"(?=x)"}]}),
            json!({"items":{"pattern":"(?=x)"}}),
            json!({"items":[{"pattern":"(?=x)"}]}),
            json!({"additionalProperties":{"pattern":"(?=x)"}}),
            json!({"additionalItems":{"pattern":"(?=x)"}}),
            json!({"contains":{"pattern":"(?=x)"}}),
            json!({"propertyNames":{"pattern":"(?=x)"}}),
            json!({"properties":{"node":{"if":{"pattern":"(?=x)"}}}}),
            json!({"patternProperties":{"^a":{"pattern":"(?=x)"}}}),
            json!({"dependentSchemas":{"a":{"pattern":"(?=x)"}}}),
            json!({"dependencies":{"a":{"pattern":"(?=x)"}}}),
            json!({"unevaluatedProperties":{"pattern":"(?=x)"}}),
            json!({"not":{"pattern":"(?=x)"}}),
            json!({"then":{"pattern":"(?=x)"}}),
        ] {
            assert_eq!(
                unsupported_schema_pattern(&schema).map(|(pattern, _)| pattern),
                Some("(?=x)"),
                "{schema}"
            );
        }
    }

    #[test]
    fn names_each_part_that_breaks_the_schema() {
        let schema = json!({
            "type":"object","required":["q","kind"],"additionalProperties":false,
            "properties":{
                "q":{"type":"string","minLength":2},
                "kind":{"enum":["a","b"]},
                "tags":{"type":"array","items":{"type":["string","null"]}},
                "note":{"type":"string"}
            }
        });
        assert_eq!(
            schema_issues(
                &json!({"q":"ok","kind":"a","tags":["x",null]}),
                &schema,
                "input"
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            schema_issues(&json!({"q":"x","tags":["x",3],"extra":1}), &schema, "input"),
            [
                "input.kind: is required",
                "input.q: must have at least 2 characters",
                "input.tags[1]: expected string or null, received number",
                "input.extra: is not allowed",
            ]
        );
    }

    #[test]
    fn follows_references_and_combined_shapes() {
        let schema = json!({
            "$ref":"#/$defs/node",
            "$defs":{"node":{
                "type":"object","required":["id"],
                "properties":{
                    "id":{"anyOf":[{"type":"integer"},{"type":"string","pattern":"^n-"}]},
                    "next":{"$ref":"#/$defs/node"}
                }
            }}
        });
        assert!(matches_schema(
            &json!({"id":1.0,"next":{"id":"n-2"}}),
            &schema
        ));
        assert_eq!(
            schema_issues(&json!({"id":1,"next":{"id":"x"}}), &schema, "input"),
            ["input.next.id: matches none of the allowed shapes"]
        );
        let one = json!({"oneOf":[{"type":"number"},{"minimum":5}],"not":{"const":3}});
        assert!(matches_schema(&json!(4), &one));
        assert!(!matches_schema(&json!(6), &one));
        assert!(!matches_schema(&json!(3.0), &one));
    }

    #[test]
    fn a_schema_that_cannot_be_applied_is_an_issue_not_a_hang() {
        for schema in [
            json!({"$ref":"#"}),
            json!({"anyOf":[{"$ref":"#"},{"$ref":"#"}]}),
            json!({"$ref":"#/$defs/missing"}),
            json!({"$ref":"https://example.com/schema"}),
            json!({"pattern":"(?=x)"}),
            json!("string"),
        ] {
            assert_eq!(
                schema_issues(&json!("x"), &schema, "input").len(),
                1,
                "{schema}"
            );
        }
    }

    #[test]
    fn decimal_steps_allow_for_rounding_and_issue_lists_stay_short() {
        let cents = json!({"multipleOf":0.1});
        assert!(matches_schema(&json!(0.3), &cents));
        assert!(!matches_schema(&json!(0.35), &cents));
        let many = json!(vec![0; 500]);
        let strings = json!({"items":{"type":"string"}});
        assert_eq!(schema_issues(&many, &strings, "input").len(), MAX_ISSUES);
    }
}
