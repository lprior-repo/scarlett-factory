//! Anthropic's root-input JSON Schema union postprocess.
//!
//! Ported from `packages/schema-compat/src/provider-compats/anthropic.ts:33-78`
//! (upstream `f342fd8c07f68339b254d15efa4ce91028efb116`).

use serde_json::{Map, Value, json};

use crate::js_json::write_js_value;

/// Merge a top-level union of object schemas for input schemas only.
///
/// The schema is already converted to JSON Schema. Non-input schemas and unions
/// containing any non-object branch are left unchanged.
pub fn merge_top_level_object_union(schema: &mut Value, is_input: bool) {
    if !is_input {
        return;
    }

    let Some(schema_object) = schema.as_object() else {
        return;
    };
    let union = schema_object
        .get("anyOf")
        .filter(|union| !union.is_null())
        .or_else(|| schema_object.get("oneOf"));
    let Some(branches) = union.and_then(Value::as_array) else {
        return;
    };
    if branches.is_empty()
        || branches
            .iter()
            .any(|branch| branch.get("type").and_then(Value::as_str) != Some("object"))
    {
        return;
    }

    let (properties, required) = merge_branches(branches);
    let Some(schema_object) = schema.as_object_mut() else {
        return;
    };
    schema_object.shift_remove("anyOf");
    schema_object.shift_remove("oneOf");
    schema_object.insert("type".to_owned(), Value::String("object".to_owned()));
    schema_object.insert("properties".to_owned(), Value::Object(properties));
    schema_object.insert("required".to_owned(), Value::Array(required));
    schema_object.insert("additionalProperties".to_owned(), Value::Bool(false));
}

fn merge_branches(branches: &[Value]) -> (Map<String, Value>, Vec<Value>) {
    let mut properties = Map::new();
    let (mut incoming, mut existing) = (String::new(), String::new());
    for branch in branches
        .iter()
        .filter_map(|branch| branch.get("properties").and_then(Value::as_object))
    {
        for (name, property_schema) in branch {
            let entry = properties
                .entry(name.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(variants) = entry {
                incoming.clear();
                write_js_value(property_schema, &mut incoming);
                if !variants.iter().any(|variant| {
                    existing.clear();
                    write_js_value(variant, &mut existing);
                    existing == incoming
                }) {
                    variants.push(property_schema.clone());
                }
            }
        }
    }
    for variants in properties.values_mut() {
        if let Value::Array(entries) = variants {
            *variants = if entries.len() == 1 {
                entries.remove(0)
            } else {
                json!({ "anyOf": std::mem::take(entries) })
            };
        }
    }

    let required = branches
        .first()
        .and_then(|branch| branch.get("required").and_then(Value::as_array))
        .map_or_else(Vec::new, |required| {
            branches
                .iter()
                .skip(1)
                .fold(required.clone(), |current, branch| {
                    let branch_required = branch
                        .get("required")
                        .and_then(Value::as_array)
                        .map_or(&[][..], Vec::as_slice);
                    current
                        .into_iter()
                        .filter(|name| branch_required.contains(name))
                        .collect()
                })
        });

    (properties, required)
}

#[cfg(test)]
mod tests {
    use super::merge_top_level_object_union;
    use serde_json::{Value, json};

    #[test]
    fn intersects_required_across_object_branches_and_keeps_only_common_fields() {
        let mut schema = json!({
            "anyOf": [
                { "type": "object", "properties": { "shared": { "type": "string" }, "first": { "type": "boolean" } }, "required": ["shared", "first"] },
                { "type": "object", "properties": { "shared": { "type": "string" }, "second": { "type": "number" } }, "required": ["shared", "second"] }
            ]
        });

        merge_top_level_object_union(&mut schema, true);

        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "shared": { "type": "string" },
                    "first": { "type": "boolean" },
                    "second": { "type": "number" }
                },
                "required": ["shared"],
                "additionalProperties": false
            })
        );
    }

    #[test]
    fn preserves_mixed_object_and_nullable_array_union_unchanged() {
        let mut schema = json!({
            "anyOf": [
                { "type": "object", "properties": { "items": { "type": "array", "items": { "type": "string" } } } },
                { "type": "array", "items": { "type": "object", "properties": { "value": { "type": "string" } } } },
                { "type": "null" }
            ]
        });
        let original = schema.clone();

        merge_top_level_object_union(&mut schema, true);

        assert_eq!(schema, original);
    }

    #[test]
    fn preserves_nullable_array_property_alternatives_while_merging_objects() {
        let nullable_array = json!({
            "anyOf": [
                { "type": "array", "items": { "type": "string" } },
                { "type": "null" }
            ]
        });
        let mut schema = json!({
            "oneOf": [
                { "type": "object", "properties": { "values": nullable_array } },
                { "type": "object", "properties": { "label": { "type": "string" } } }
            ]
        });

        merge_top_level_object_union(&mut schema, true);

        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "values": { "anyOf": [
                        { "type": "array", "items": { "type": "string" } },
                        { "type": "null" }
                    ] },
                    "label": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            })
        );
    }

    #[test]
    fn represents_distinct_property_schemas_as_property_any_of() {
        let mut schema = json!({
            "anyOf": [
                { "type": "object", "properties": { "value": { "type": "string" }, "label": { "type": "string" } }, "required": ["value", "label"] },
                { "type": "object", "properties": { "value": { "type": "number" }, "label": { "type": "string" } }, "required": ["value", "label"] }
            ]
        });

        merge_top_level_object_union(&mut schema, true);

        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "value": { "anyOf": [{ "type": "string" }, { "type": "number" }] },
                    "label": { "type": "string" }
                },
                "required": ["value", "label"],
                "additionalProperties": false
            })
        );
    }

    #[test]
    fn does_not_merge_output_schemas() {
        let mut schema = json!({
            "anyOf": [
                { "type": "object", "properties": { "left": { "type": "string" } } },
                { "type": "object", "properties": { "right": { "type": "string" } } }
            ]
        });
        let original: Value = schema.clone();

        merge_top_level_object_union(&mut schema, false);

        assert_eq!(schema, original);
    }
}
