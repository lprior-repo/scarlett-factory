use serde_json::{Map, Value};
use std::collections::HashSet;

const MAX_REF_EXPANSION_DEPTH: usize = 64;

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
    resolve_refs(schema, &snapshot, &definitions, &mut HashSet::new(), 0);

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
    depth: usize,
) {
    if let Value::Object(object) = value {
        if let Some(reference) = object
            .get("$ref")
            .and_then(Value::as_str)
            .map(str::to_owned)
        {
            resolve_reference(
                value,
                &reference,
                root_snapshot,
                definitions,
                visiting,
                depth,
            );
            resolve_refs(value, root_snapshot, definitions, visiting, depth);
            return;
        }
        object
            .values_mut()
            .for_each(|child| resolve_refs(child, root_snapshot, definitions, visiting, depth));
    } else if let Value::Array(values) = value {
        values
            .iter_mut()
            .for_each(|item| resolve_refs(item, root_snapshot, definitions, visiting, depth));
    }
}

fn resolve_reference(
    value: &mut Value,
    reference: &str,
    root_snapshot: &Value,
    definitions: &Map<String, Value>,
    visiting: &mut HashSet<String>,
    depth: usize,
) {
    let Some(resolved) = resolve_ref(reference, root_snapshot, definitions) else {
        if let Value::Object(object) = value {
            collapse_reference_to_object(object);
        }
        return;
    };
    if visiting.contains(reference) || depth >= MAX_REF_EXPANSION_DEPTH {
        if let Value::Object(object) = value {
            collapse_reference_to_object(object);
        }
        return;
    }

    let siblings = match std::mem::replace(value, Value::Null) {
        Value::Object(mut object) => {
            drop(object.remove("$ref"));
            object
        }
        _ => Map::new(),
    };
    visiting.insert(reference.to_owned());
    let mut expanded = resolved.clone();
    resolve_refs(
        &mut expanded,
        root_snapshot,
        definitions,
        visiting,
        depth + 1,
    );
    visiting.remove(reference);
    match expanded {
        Value::Object(mut expanded_object) => {
            expanded_object.extend(siblings);
            *value = Value::Object(expanded_object);
        }
        Value::Bool(true) if siblings.is_empty() => *value = Value::Bool(true),
        Value::Bool(true) => *value = Value::Object(siblings),
        Value::Bool(false) if siblings.is_empty() => *value = Value::Bool(false),
        Value::Bool(false) => {
            // Keep the false schema's meaning while retaining reference-site
            // annotations/keywords as a sibling schema.
            *value = serde_json::json!({"allOf": [false, Value::Object(siblings)]});
        }
        other => *value = other,
    }
}

fn collapse_reference_to_object(object: &mut Map<String, Value>) {
    drop(object.remove("$ref"));
    object
        .entry("type".to_owned())
        .or_insert_with(|| Value::String("object".to_owned()));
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
    let key = decode_definition_pointer_segment(key)?;
    definitions.get(key.as_str())
}

fn decode_definition_pointer_segment(segment: &str) -> Option<String> {
    let mut decoded = String::with_capacity(segment.len());
    let mut chars = segment.chars();
    while let Some(character) = chars.next() {
        match character {
            '/' => return None,
            '~' => match chars.next()? {
                '0' => decoded.push('~'),
                '1' => decoded.push('/'),
                _ => return None,
            },
            other => decoded.push(other),
        }
    }
    (!decoded.is_empty()).then_some(decoded)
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
    fn reference_site_metadata_wins_over_definition_metadata() {
        let mut schema = json!({
            "$defs": {"Item": {"type": "string", "description": "definition", "title": "Definition title"}},
            "properties": {"item": {
                "$ref": "#/$defs/Item",
                "description": "call-site description",
                "title": "Call-site title",
                "examples": ["example"]
            }}
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(
            schema["properties"]["item"],
            json!({
                "type": "string",
                "description": "call-site description",
                "title": "Call-site title",
                "examples": ["example"]
            })
        );
    }

    #[test]
    fn expands_boolean_definition_values_without_coercing_them_to_objects() {
        let mut schema = json!({
            "$defs": {"Allowed": true, "Forbidden": false},
            "properties": {
                "allowed": {"$ref": "#/$defs/Allowed", "description": "allowed field"},
                "forbidden": {"$ref": "#/$defs/Forbidden", "description": "blocked field"},
                "bare": {"$ref": "#/$defs/Allowed"}
            }
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(
            schema["properties"]["allowed"],
            json!({"description": "allowed field"})
        );
        assert_eq!(
            schema["properties"]["forbidden"],
            json!({"allOf": [false, {"description": "blocked field"}]})
        );
        assert_eq!(schema["properties"]["bare"], json!(true));
    }

    #[test]
    fn resolves_escaped_definition_names_and_aliases_boolean_schemas() {
        let mut schema = json!({
            "$defs": {
                "A/B~C": true,
                "Alias": {"$ref": "#/$defs/A~1B~0C"}
            },
            "properties": {"item": {"$ref": "#/$defs/Alias"}}
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(schema["properties"]["item"], json!(true));
    }

    #[test]
    fn long_reference_chains_stop_at_the_expansion_limit() {
        let mut definitions = serde_json::Map::new();
        for index in 0..=65 {
            let value = if index == 65 {
                json!({"type": "string"})
            } else {
                json!({"$ref": format!("#/$defs/D{}", index + 1)})
            };
            definitions.insert(format!("D{index}"), value);
        }
        let mut schema = json!({
            "$defs": definitions,
            "properties": {"item": {"$ref": "#/$defs/D0", "description": "kept"}}
        });
        inline_refs_and_drop_definitions(&mut schema);
        assert_eq!(schema["properties"]["item"]["type"], "object");
        assert_eq!(schema["properties"]["item"]["description"], "kept");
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
