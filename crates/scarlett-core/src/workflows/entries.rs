use super::{Issue, issue};
use serde_json::Value;

pub(super) fn validate_schema(schema: &Value, path: &str, issues: &mut Vec<Issue>) {
    validate_schema_at(schema, path, 0, issues);
}

const MAX_SCHEMA_DEPTH: usize = 64;

fn validate_schema_at(schema: &Value, path: &str, depth: usize, issues: &mut Vec<Issue>) {
    if depth > MAX_SCHEMA_DEPTH {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Dynamic workflow schema exceeds maximum nesting depth.",
        ));
        return;
    }
    let Some(object) = schema.as_object() else {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Schema must be a JSON Schema object.",
        ));
        return;
    };
    validate_keywords(object, path, issues);
    validate_children(object, path, depth, issues);
}

fn supported_kind(kind: &str) -> bool {
    matches!(
        kind,
        "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
    )
}

fn primitive(value: &Value) -> bool {
    value.is_string() || value.is_number() || value.is_boolean() || value.is_null()
}

fn validate_keywords(object: &serde_json::Map<String, Value>, path: &str, issues: &mut Vec<Issue>) {
    for keyword in [
        "oneOf",
        "anyOf",
        "allOf",
        "not",
        "$ref",
        "patternProperties",
        "discriminator",
    ] {
        if object.contains_key(keyword) {
            issues.push(issue(
                "unsupported-schema-keyword",
                path,
                &format!(
                    "Dynamic workflow schema uses unsupported JSON Schema keyword \"{keyword}\"."
                ),
            ));
        }
    }
    if let Some(schema_type) = object.get("type") {
        let accepted = schema_type.as_str().is_some_and(supported_kind)
            || schema_type.as_array().is_some_and(|values| {
                !values.is_empty()
                    && values
                        .iter()
                        .all(|value| value.as_str().is_some_and(supported_kind))
            });
        if !accepted {
            issues.push(issue(
                "unsupported-schema-keyword",
                path,
                "JSON Schema uses an unsupported type.",
            ));
        }
    }
    if object.get("const").is_some_and(|value| !primitive(value)) {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Only primitive JSON Schema const values are supported.",
        ));
    }
    if let Some(values) = object.get("enum").and_then(Value::as_array)
        && values.iter().any(|value| !primitive(value))
    {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Only primitive JSON Schema enum values are supported.",
        ));
    }
    if object.get("items").is_some_and(Value::is_array) {
        issues.push(issue(
            "unsupported-schema-keyword",
            path,
            "Tuple-form JSON Schema items are not supported.",
        ));
    }
}

fn validate_children(
    object: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    issues: &mut Vec<Issue>,
) {
    for (keyword, child) in object {
        match keyword.as_str() {
            "properties" if child.is_object() => {
                if let Some(properties) = child.as_object() {
                    for (key, schema) in properties {
                        validate_schema_at(
                            schema,
                            &format!("{path}/properties/{}", pointer_escape(key)),
                            depth + 1,
                            issues,
                        );
                    }
                }
            }
            "items" if child.is_object() => {
                validate_schema_at(child, &format!("{path}/items"), depth + 1, issues)
            }
            "additionalProperties" if child.is_object() => validate_schema_at(
                child,
                &format!("{path}/additionalProperties"),
                depth + 1,
                issues,
            ),
            _ => {}
        }
    }
}

fn pointer_escape(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod timer_preflight_tests {
    use crate::workflows::prepare;
    use serde_json::{Value, json};

    fn finish(entry: Value) -> Result<(), String> {
        let config = json!({
            "id": "workflow",
            "inputSchema": {},
            "outputSchema": {},
            "graph": [entry]
        });
        prepare(&config).map(|_| ())
    }

    #[test]
    fn sleep_preflight_matches_runtime_millisecond_conversion() {
        assert!(finish(json!({"type": "sleep", "id": "pause", "duration": 0.5})).is_ok());
        for duration in [json!(-1), json!(f64::MAX)] {
            assert!(finish(json!({"type": "sleep", "id": "pause", "duration": duration})).is_err());
        }
    }

    #[test]
    fn sleep_until_preflight_requires_rfc3339_and_accepts_past_dates() {
        assert!(
            finish(json!({
                "type": "sleepUntil",
                "id": "pause-until",
                "date": "2000-01-01T00:00:00.000Z"
            }))
            .is_ok()
        );
        assert!(
            finish(json!({
                "type": "sleepUntil",
                "id": "pause-until",
                "date": "2024-02-30T00:00:00Z"
            }))
            .is_err()
        );
    }
}
