//! Google Gemini JSON Schema reference compatibility.
//!
//! Behavior is pinned to `packages/schema-compat/src/provider-compats/google.ts`:
//! `inlineRefsAndDropDefinitions` (188–206), `resolveRefs` (208–242), and
//! `resolveRef` (244–258), upstream revision
//! `f342fd8c07f68339b254d15efa4ce91028efb116`.

use serde_json::{Map, Value};
use std::collections::HashSet;

/// Inlines Google-supported local schema references, then removes definition maps.
///
/// Like the source, `definitions` takes precedence over `$defs`; only `#`,
/// `#/definitions/<key>`, and `#/$defs/<key>` are resolved. Missing or currently
/// visiting refs become `{ "type": "object" }`, retaining any sibling fields.
pub fn inline_refs_and_drop_definitions(schema: &mut Value) {
    if !contains_ref(schema) {
        return;
    }

    let snapshot = schema.clone();
    let definitions = snapshot
        .get("definitions")
        .filter(|value| !value.is_null())
        .or_else(|| snapshot.get("$defs").filter(|value| !value.is_null()))
        .and_then(Value::as_object)
        .map_or_else(Map::new, Clone::clone);
    resolve_refs(schema, &snapshot, &definitions, &mut HashSet::new());

    if let Some(object) = schema.as_object_mut() {
        drop(object.remove("definitions"));
        drop(object.remove("$defs"));
    }
}

fn contains_ref(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.contains_key("$ref") || object.values().any(contains_ref),
        Value::Array(values) => values.iter().any(contains_ref),
        _ => false,
    }
}

fn resolve_refs(
    value: &mut Value,
    root_snapshot: &Value,
    definitions: &Map<String, Value>,
    visiting: &mut HashSet<String>,
) {
    match value {
        Value::Object(object) => resolve_object(object, root_snapshot, definitions, visiting),
        Value::Array(values) => values
            .iter_mut()
            .for_each(|item| resolve_refs(item, root_snapshot, definitions, visiting)),
        _ => {}
    }
}

fn resolve_object(
    object: &mut Map<String, Value>,
    root_snapshot: &Value,
    definitions: &Map<String, Value>,
    visiting: &mut HashSet<String>,
) {
    let keys = object.keys().cloned().collect::<Vec<_>>();
    keys.into_iter().for_each(|key| {
        let reference = object.get(&key).and_then(Value::as_str).map(str::to_owned);
        if key == "$ref" {
            if let Some(reference) = reference {
                resolve_reference(object, &reference, root_snapshot, definitions, visiting);
            } else if let Some(child) = object.get_mut(&key) {
                resolve_refs(child, root_snapshot, definitions, visiting);
            }
        } else if let Some(child) = object.get_mut(&key) {
            resolve_refs(child, root_snapshot, definitions, visiting);
        }
    });
}

fn resolve_reference(
    object: &mut Map<String, Value>,
    reference: &str,
    root_snapshot: &Value,
    definitions: &Map<String, Value>,
    visiting: &mut HashSet<String>,
) {
    let Some(resolved) = resolve_ref(reference, root_snapshot, definitions) else {
        drop(object.remove("$ref"));
        object.insert("type".to_owned(), Value::String("object".to_owned()));
        return;
    };
    if visiting.contains(reference) {
        drop(object.remove("$ref"));
        object.insert("type".to_owned(), Value::String("object".to_owned()));
        return;
    }

    drop(object.remove("$ref"));
    visiting.insert(reference.to_owned());
    let mut expanded = resolved.clone();
    resolve_refs(&mut expanded, root_snapshot, definitions, visiting);
    visiting.remove(reference);
    if let Value::Object(expanded_object) = expanded {
        object.extend(expanded_object);
    }
}

fn resolve_ref<'a>(
    reference: &str,
    root_snapshot: &'a Value,
    definitions: &'a Map<String, Value>,
) -> Option<&'a Value> {
    if reference == "#" {
        return Some(root_snapshot);
    }
    let key = reference
        .strip_prefix("#/definitions/")
        .or_else(|| reference.strip_prefix("#/$defs/"))?;
    if key.is_empty() {
        return None;
    }
    definitions.get(key)
}

#[cfg(test)]
mod tests {
    use super::inline_refs_and_drop_definitions;
    use serde_json::json;

    #[test]
    fn expands_nested_definition_refs_and_drops_both_definition_fields() {
        let mut schema = json!({
            "properties": {"user": {"$ref": "#/definitions/User"}},
            "definitions": {
                "User": {"type": "object", "properties": {"name": {"$ref": "#/$defs/Name"}}},
                "Name": {"type": "string"}
            },
            "$defs": {"Name": {"type": "number"}}
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(
            schema,
            json!({"properties":{"user":{"type":"object","properties":{"name":{"type":"string"}}}}})
        );
    }

    #[test]
    fn collapses_recursive_and_unresolved_references_but_keeps_siblings() {
        let mut schema = json!({
            "$defs": {"Node": {"type": "object", "properties": {
                "next": {"$ref": "#/$defs/Node"}
            }}},
            "properties": {
                "node": {"$ref": "#/$defs/Node", "description": "node"},
                "missing": {"$ref": "#/definitions/Absent", "description": "missing"}
            }
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(
            schema,
            json!({"properties":{
                "node":{"type":"object","properties":{"next":{"type":"object"}},"description":"node"},
                "missing":{"type":"object","description":"missing"}
            }})
        );
    }

    #[test]
    fn root_reference_expands_from_an_immutable_snapshot() {
        let mut schema = json!({"type":"object", "properties":{"child":{"$ref":"#"}}});
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(schema["properties"]["child"]["type"], "object");
        assert_eq!(
            schema["properties"]["child"]["properties"]["child"]["type"],
            "object"
        );
    }

    #[test]
    fn collapses_multi_definition_cycles_and_resolves_refs_in_arrays() {
        let mut schema = json!({
            "items": [
                {"$ref": "#/$defs/First"}
            ],
            "$defs": {
                "First": {"type": "object", "properties": {
                    "second": {"$ref": "#/$defs/Second"}
                }},
                "Second": {"type": "object", "properties": {
                    "first": {"$ref": "#/$defs/First"}
                }}
            }
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(
            schema,
            json!({"items":[{
                "type":"object",
                "properties":{"second":{
                    "type":"object",
                    "properties":{"first":{"type":"object"}}
                }}
            }]})
        );
    }

    #[test]
    fn unrelated_schemas_are_left_untouched() {
        let mut schema = json!({"definitions":{"Unused":{"type":"string"}},"type":"string"});
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(
            schema,
            json!({"definitions":{"Unused":{"type":"string"}},"type":"string"})
        );
    }
}
