//! Gemini JSON Schema compatibility for nullable unions.
//!
//! Ported from `packages/schema-compat/src/provider-compats/google.ts` in the
//! pinned Mastra reference at f342fd8c07f68339b254d15efa4ce91028efb116.
//! `fixAISDKNullableUnionTypes` is defined at lines 23-103.

use serde_json::{Map, Value};

/// Fix nullable type unions and recursively normalize nested JSON Schema nodes.
///
/// Mirrors the pinned `fixAISDKNullableUnionTypes(schema)` implementation
/// (`google.ts:23-103`). Non-object inputs are returned unchanged.
pub fn fix_aisdk_nullable_union_types(schema: &Value) -> Value {
    let Some(source) = schema.as_object() else {
        return schema.clone();
    };
    let mut result = source.clone();

    fix_type_array(&mut result);
    fix_enum_and_const(&mut result);

    if let Some(any_of) = result.get("anyOf").and_then(Value::as_array)
        && any_of.iter().any(is_null_schema)
    {
        return reduce_nullable_any_of(&result, any_of);
    }

    recurse_schema_children(&mut result);
    normalize_any_of(&mut result)
}

fn fix_type_array(result: &mut Map<String, Value>) {
    let Some(types) = result.get("type").and_then(Value::as_array) else {
        return;
    };
    let non_null_types: Vec<&Value> = types
        .iter()
        .filter(|value| value.as_str() != Some("null"))
        .collect();
    if let [only_type] = non_null_types.as_slice() {
        result.insert("type".to_owned(), (**only_type).clone());
        result.insert("nullable".to_owned(), Value::Bool(true));
    } else {
        result.remove("type");
        result.remove("nullable");
    }
}

fn fix_enum_and_const(result: &mut Map<String, Value>) {
    let has_non_string_enum = result
        .get("enum")
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().any(|value| !value.is_string()));
    if has_non_string_enum {
        result.remove("enum");
    }
    if result.get("const").is_some_and(|value| !value.is_string()) {
        result.remove("const");
    }
}

fn is_null_schema(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|schema| schema.get("type"))
        .and_then(Value::as_str)
        == Some("null")
}

fn reduce_nullable_any_of(result: &Map<String, Value>, any_of: &[Value]) -> Value {
    let non_null_schemas: Vec<&Value> = any_of
        .iter()
        .filter(|schema| !is_null_schema(schema))
        .collect();
    let mut rest = result.clone();
    rest.remove("anyOf");
    if let [only_schema] = non_null_schemas.as_slice()
        && only_schema.is_object()
    {
        let fixed_other = fix_aisdk_nullable_union_types(only_schema);
        return merge_nullable_sibling(rest, fixed_other);
    }
    Value::Object(rest)
}

fn merge_nullable_sibling(mut rest: Map<String, Value>, fixed_other: Value) -> Value {
    if let Some(fixed) = fixed_other.as_object() {
        fixed.iter().for_each(|(key, value)| {
            rest.insert(key.clone(), value.clone());
        });
        if fixed.get("type").is_some_and(js_truthy) {
            rest.insert("nullable".to_owned(), Value::Bool(true));
        }
    }
    Value::Object(rest)
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn recurse_schema_children(result: &mut Map<String, Value>) {
    if let Some(properties) = result.get_mut("properties").and_then(Value::as_object_mut) {
        properties.values_mut().for_each(|value| {
            *value = fix_aisdk_nullable_union_types(value);
        });
    }
    if let Some(items) = result.get_mut("items") {
        if let Some(tuple_items) = items.as_array_mut() {
            tuple_items.iter_mut().for_each(|item| {
                *item = fix_aisdk_nullable_union_types(item);
            });
        } else {
            *items = fix_aisdk_nullable_union_types(items);
        }
    }
    if let Some(additional) = result.get_mut("additionalProperties")
        && additional.is_object()
    {
        *additional = fix_aisdk_nullable_union_types(additional);
    }
    ["anyOf", "oneOf", "allOf"].iter().for_each(|key| {
        if let Some(schemas) = result.get_mut(*key).and_then(Value::as_array_mut) {
            schemas.iter_mut().for_each(|schema| {
                *schema = fix_aisdk_nullable_union_types(schema);
            });
        }
    });
}

fn normalize_any_of(result: &mut Map<String, Value>) -> Value {
    let description = result
        .get("description")
        .filter(|value| js_truthy(value))
        .cloned();
    let Some(any_of) = result.get_mut("anyOf").and_then(Value::as_array_mut) else {
        return Value::Object(result.clone());
    };
    if let Some(description) = description {
        any_of.iter_mut().for_each(|schema| {
            if let Some(schema) = schema.as_object_mut() {
                let should_inherit = schema
                    .get("description")
                    .is_none_or(|description| !js_truthy(description));
                if should_inherit {
                    schema.insert("description".to_owned(), description.clone());
                }
            }
        });
    }
    let normalized = any_of.clone();
    Value::Object(Map::from_iter([(
        "anyOf".to_owned(),
        Value::Array(normalized),
    )]))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::fix_aisdk_nullable_union_types;

    #[test]
    fn reduces_nullable_type_union_and_preserves_non_null_siblings() {
        let input = json!({
            "type": ["null", "string"],
            "nullable": false,
            "description": "outer",
            "enum": ["a", "b"]
        });
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({
                "type": "string",
                "nullable": true,
                "description": "outer",
                "enum": ["a", "b"]
            })
        );
    }

    #[test]
    fn removes_null_only_type_and_clears_nullable() {
        let input = json!({"type": ["null"], "nullable": true, "title": "empty"});
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({"title": "empty"})
        );
    }

    #[test]
    fn removes_multi_non_null_type_array_and_nullable() {
        let input = json!({"type": ["null", "string", "number"], "nullable": true});
        assert_eq!(fix_aisdk_nullable_union_types(&input), json!({}));
    }

    #[test]
    fn reduces_nullable_any_of_and_nested_schema_shapes() {
        let input = json!({
            "type": "object",
            "properties": {
                "entry": {
                    "anyOf": [
                        {"type": "null"},
                        {"type": "array", "items": {"type": ["integer", "null"]}}
                    ]
                }
            },
            "items": [
                {"type": ["boolean", "null"]},
                {"oneOf": [{"type": ["string", "null"]}]}
            ],
            "additionalProperties": {"type": ["number", "null"]}
        });
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({
                "type": "object",
                "properties": {
                    "entry": {"type": "array", "items": {"type": "integer", "nullable": true}, "nullable": true}
                },
                "items": [
                    {"type": "boolean", "nullable": true},
                    {"oneOf": [{"type": "string", "nullable": true}]}
                ],
                "additionalProperties": {"type": "number", "nullable": true}
            })
        );
    }

    #[test]
    fn null_only_any_of_is_removed_but_keeps_other_siblings() {
        let input = json!({
            "anyOf": [{"type": "null"}],
            "description": "outer",
            "title": "retained"
        });
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({"description": "outer", "title": "retained"})
        );
    }

    #[test]
    fn nullable_any_of_keeps_outer_metadata_but_nested_metadata_wins() {
        let input = json!({
            "anyOf": [
                {"type": "null"},
                {"type": "string", "description": "inner", "title": "nested"}
            ],
            "description": "outer",
            "title": "outer title",
            "nullable": false
        });
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({
                "type": "string",
                "description": "inner",
                "title": "nested",
                "nullable": true
            })
        );
    }

    #[test]
    fn nullable_any_of_without_single_object_discards_union_only() {
        let input = json!({
            "anyOf": [{"type": "null"}, {"type": "string"}, {"type": "number"}],
            "description": "outer",
            "title": "retained"
        });
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({"description": "outer", "title": "retained"})
        );
    }

    #[test]
    fn propagates_any_of_sibling_description_with_child_precedence() {
        let input = json!({
            "anyOf": [
                {"type": "string"},
                {"type": "number", "description": "specific"},
                "boolean"
            ],
            "description": "shared",
            "title": "discarded sibling"
        });
        assert_eq!(
            fix_aisdk_nullable_union_types(&input),
            json!({"anyOf": [
                {"type": "string", "description": "shared"},
                {"type": "number", "description": "specific"},
                "boolean"
            ]})
        );
    }
}
