//! Schema-directed null conversion for validation inputs.
//!
//! Ported from `packages/schema-compat/src/null-to-undefined.ts` (upstream
//! `null-to-undefined.ts`, lines 13-109): optional object-property nulls become
//! explicit [`NullableInputValue::Undefined`] values; required properties and
//! null array elements remain null. This enum is the native validation boundary:
//! `serde_json::Value` cannot represent JavaScript `undefined`, and converting
//! back to JSON must omit undefined object properties (the input was JSON, so
//! undefined array entries cannot occur).

use serde_json::{Map, Value};

/// Transformed JSON input, with undefined object properties represented explicitly.
#[derive(Debug, Clone, PartialEq)]
pub enum NullableInputValue {
    /// A property whose optional null input was converted to undefined.
    Undefined,
    /// An unmodified JSON scalar or null value.
    Json(Value),
    /// A JSON array with its schema-directed nested values.
    Array(Vec<Self>),
    /// An object preserving its original property order and undefined entries.
    Object(Vec<(String, Self)>),
}

impl NullableInputValue {
    /// Converts the native validation value back to JSON, omitting undefined object fields.
    ///
    /// Undefined array entries serialize as null, matching JSON serialization semantics.
    pub fn into_json(self) -> Value {
        match self {
            Self::Undefined => Value::Null,
            Self::Json(value) => value,
            Self::Array(items) => Value::Array(items.into_iter().map(Self::into_json).collect()),
            Self::Object(entries) => Value::Object(
                entries
                    .into_iter()
                    .filter_map(|(key, value)| match value {
                        Self::Undefined => None,
                        other => Some((key, other.into_json())),
                    })
                    .collect::<Map<_, _>>(),
            ),
        }
    }
}

/// Converts optional null-valued object properties to explicit undefined values.
///
/// Branch selection follows object requirements and discriminator `const`/`enum`
/// constraints before applying a branch. Parent `properties`, `required`, and
/// `items` constraints are retained when a matching union branch is selected.
pub fn transform_null_to_undefined(value: &Value, json_schema: &Value) -> NullableInputValue {
    if value.is_null() {
        return NullableInputValue::Json(Value::Null);
    }

    let Some(schema) = json_schema.as_object() else {
        return from_json(value);
    };

    if let Some(branches) = union_branches(schema) {
        let parent = without_union(schema);
        return match find_matching_branch(value, branches) {
            Some(branch) => transform_null_to_undefined(value, &merge_schemas(parent, branch)),
            None if parent.contains_key("properties") || parent.contains_key("items") => {
                transform_null_to_undefined(value, &Value::Object(parent))
            }
            None => from_json(value),
        };
    }

    transform_value(value, schema)
}

fn transform_value(value: &Value, schema: &Map<String, Value>) -> NullableInputValue {
    if let Some(items) = value.as_array() {
        if let Some(item_schema @ Value::Object(_)) = schema.get("items") {
            return NullableInputValue::Array(
                items
                    .iter()
                    .map(|item| transform_null_to_undefined(item, item_schema))
                    .collect(),
            );
        }
        return from_json(value);
    }

    let Some(object) = value.as_object() else {
        return NullableInputValue::Json(value.clone());
    };
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return from_json(value);
    };
    let required = required_keys(schema);

    NullableInputValue::Object(
        object
            .iter()
            .map(|(key, property_value)| {
                let transformed = if property_value.is_null() && !required.contains(&key.as_str()) {
                    NullableInputValue::Undefined
                } else if let Some(property_schema) = properties.get(key) {
                    transform_null_to_undefined(property_value, property_schema)
                } else {
                    from_json(property_value)
                };
                (key.clone(), transformed)
            })
            .collect(),
    )
}

fn from_json(value: &Value) -> NullableInputValue {
    match value {
        Value::Array(items) => NullableInputValue::Array(items.iter().map(from_json).collect()),
        Value::Object(entries) => NullableInputValue::Object(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), from_json(value)))
                .collect(),
        ),
        _ => NullableInputValue::Json(value.clone()),
    }
}

fn union_branches(schema: &Map<String, Value>) -> Option<&Vec<Value>> {
    schema
        .get("anyOf")
        .filter(|value| !value.is_null())
        .or_else(|| schema.get("oneOf"))
        .and_then(Value::as_array)
}

fn without_union(schema: &Map<String, Value>) -> Map<String, Value> {
    schema
        .iter()
        .filter(|(key, _)| key.as_str() != "anyOf" && key.as_str() != "oneOf")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn find_matching_branch<'a>(
    value: &Value,
    branches: &'a [Value],
) -> Option<&'a Map<String, Value>> {
    branches
        .iter()
        .filter_map(Value::as_object)
        .find(|branch| branch_matches(value, branch))
}

fn branch_matches(value: &Value, branch: &Map<String, Value>) -> bool {
    if let Some(items) = value.as_array() {
        let types = schema_types(branch);
        if !branch.contains_key("items") && !types.contains(&"array") {
            return false;
        }
        return match branch.get("items") {
            Some(schema @ Value::Object(_)) => items.iter().all(|item| item_matches(item, schema)),
            _ => true,
        };
    }

    let Some(object) = value.as_object() else {
        return false;
    };
    let types = schema_types(branch);
    if !branch.contains_key("properties")
        && !branch.contains_key("anyOf")
        && !branch.contains_key("oneOf")
        && !types.contains(&"object")
    {
        return false;
    }
    object_matches_branch(object, branch)
}

fn schema_types(schema: &Map<String, Value>) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(kind)) => vec![kind.as_str()],
        _ => Vec::new(),
    }
}

fn item_matches(item: &Value, schema: &Value) -> bool {
    if item.is_null() || !item.is_object() && !item.is_array() {
        return true;
    }
    let Some(schema_object) = schema.as_object() else {
        return true;
    };
    if let Some(branches) = union_branches(schema_object) {
        return find_matching_branch(item, branches).is_some();
    }
    item.as_object()
        .is_none_or(|object| object_matches_branch(object, schema_object))
}

fn object_matches_branch(value: &Map<String, Value>, branch: &Map<String, Value>) -> bool {
    let required = required_keys(branch);
    if required.iter().any(|key| !value.contains_key(*key)) {
        return false;
    }
    let Some(properties) = branch.get("properties").and_then(Value::as_object) else {
        return true;
    };
    properties.iter().all(|(key, property)| {
        let Some(actual) = value.get(key) else {
            return true;
        };
        let Some(property) = property.as_object() else {
            return true;
        };
        property
            .get("const")
            .is_none_or(|expected| expected == actual)
            && property
                .get("enum")
                .and_then(Value::as_array)
                .is_none_or(|allowed| allowed.contains(actual))
    })
}

fn required_keys(schema: &Map<String, Value>) -> Vec<&str> {
    schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn merge_schemas(parent: Map<String, Value>, branch: &Map<String, Value>) -> Value {
    let mut merged = parent.clone();
    merged.extend(
        branch
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );
    if let Some(items) = parent.get("items")
        && !matches!(items, Value::Null | Value::Bool(false))
        && matches!(
            branch.get("items"),
            None | Some(Value::Null | Value::Bool(false))
        )
    {
        merged.insert("items".to_owned(), items.clone());
    }
    if let Some(parent_properties) = parent.get("properties").and_then(Value::as_object) {
        let mut properties = parent_properties.clone();
        if let Some(branch_properties) = branch.get("properties").and_then(Value::as_object) {
            properties.extend(
                branch_properties
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
        }
        merged.insert("properties".to_owned(), Value::Object(properties));
        let required = parent
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(
                branch
                    .get("required")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten(),
            )
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>();
        merged.insert(
            "required".to_owned(),
            Value::Array(required.into_iter().map(Value::String).collect()),
        );
    }
    Value::Object(merged)
}

#[cfg(test)]
mod tests {
    use super::{NullableInputValue as Input, transform_null_to_undefined};
    use serde_json::json;

    #[test]
    fn selects_discriminated_object_branch_and_preserves_required_null() {
        let schema = json!({"oneOf": [
            {"type":"object", "properties":{"kind":{"const":"a"},"note":{"type":"string"}}, "required":["kind"]},
            {"type":"object", "properties":{"kind":{"const":"b"},"note":{"type":["string","null"]}}, "required":["kind","note"]}
        ]});
        assert_eq!(
            transform_null_to_undefined(&json!({"kind":"a","note":null}), &schema),
            Input::Object(vec![
                ("kind".into(), Input::Json(json!("a"))),
                ("note".into(), Input::Undefined)
            ])
        );
        assert_eq!(
            transform_null_to_undefined(&json!({"kind":"b","note":null}), &schema),
            Input::Object(vec![
                ("kind".into(), Input::Json(json!("b"))),
                ("note".into(), Input::Json(serde_json::Value::Null))
            ])
        );
    }

    #[test]
    fn transforms_homogeneous_arrays_but_not_tuple_items() {
        let address =
            json!({"type":"object", "properties":{"name":{"type":"string"}}, "required":[]});
        let homogeneous = json!({"items":address});
        assert_eq!(
            transform_null_to_undefined(&json!([{"name":null}]), &homogeneous),
            Input::Array(vec![Input::Object(vec![("name".into(), Input::Undefined)])])
        );
        let tuple = json!({"items":[address, {"type":"array", "items":address}]});
        let tuple_value = json!([{"name":null}, [{"name":null}]]);
        assert_eq!(
            transform_null_to_undefined(&tuple_value, &tuple).into_json(),
            tuple_value
        );
    }

    #[test]
    fn preserves_parent_items_and_properties_when_union_branch_selected() {
        let schema = json!({"properties":{"items":{"type":"array"}},
            "items":{"type":"object", "properties":{"note":{"type":"string"}}},
            "anyOf":[{"type":"array"}, {"type":"null"}]});
        assert_eq!(
            transform_null_to_undefined(&json!([{"note":null}]), &schema),
            Input::Array(vec![Input::Object(vec![("note".into(), Input::Undefined)])])
        );
    }

    #[test]
    fn json_boundary_omits_undefined_object_fields() {
        let schema = json!({"properties":{"optional":{"type":"string"}}, "required":["kept"]});
        assert_eq!(
            transform_null_to_undefined(&json!({"optional":null,"kept":null}), &schema).into_json(),
            json!({"kept":null})
        );
    }
}
