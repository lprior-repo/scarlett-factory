//! Google Gemini enum compatibility, grounded in the pinned upstream
//! `packages/schema-compat/src/provider-compats/google.ts` implementation
//! (`inferLiteralTypes`: lines 109–127; `appendDescription`: 129–131;
//! note state: 133–135; `toGeminiEnum`: 136–180).
//!
//! The caller owns one `GeminiEnumState` per schema-node identity and reuses it
//! when normalizing that same node. This mirrors the upstream module-level
//! `WeakSet`: `toGeminiEnum` marks the node at line 179, and the later nullable
//! collapse checks/propagates that mark at lines 445 and 462. A fresh state
//! represents a fresh node; this single-node API does not track object identity.

use serde_json::{Map, Value};

use crate::js_json::write_js_value;

/// Per-node handoff that records whether enum normalization added an allowed-values note.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GeminiEnumState {
    carries_allowed_values_note: bool,
}

impl GeminiEnumState {
    /// Whether a prior normalization of this node added its allowed-values note.
    #[must_use]
    pub const fn carries_allowed_values_note(self) -> bool {
        self.carries_allowed_values_note
    }
}

/// Convert one JSON Schema node's enum to the shape Gemini accepts.
///
/// Reuse `state` for repeated normalization of the same node. Repeating this
/// operation is idempotent after an enum is removed, and the state remains set
/// so a later wrapper/collapse can preserve the note, matching upstream handoff.
pub fn to_gemini_enum(node: &mut Value, state: &mut GeminiEnumState) {
    let Some(schema) = node.as_object_mut() else {
        return;
    };
    let string_node = schema.get("type").and_then(Value::as_str) == Some("string")
        || (!schema.contains_key("type") && !schema.contains_key("anyOf"));
    let Some(values) = schema.get_mut("enum").and_then(Value::as_array_mut) else {
        return;
    };
    if values.is_empty() {
        return;
    }

    let has_null = values.iter().any(Value::is_null);
    if string_node
        && values.iter().any(Value::is_string)
        && values.iter().all(|value| {
            value.is_null() || value.as_str().is_some_and(|literal| !literal.is_empty())
        })
    {
        values.retain(|value| !value.is_null());
        schema.insert("type".to_owned(), Value::String("string".to_owned()));
        if has_null {
            schema.insert("nullable".to_owned(), Value::Bool(true));
        }
        return;
    }

    let values = std::mem::take(values);
    schema.shift_remove("enum");
    if has_null {
        schema.insert("nullable".to_owned(), Value::Bool(true));
    }

    if !schema.contains_key("type")
        && !schema.contains_key("anyOf")
        && let Some(types) = infer_literal_types(&values)
    {
        if let [kind] = types.as_slice() {
            schema.insert("type".to_owned(), Value::String((*kind).to_owned()));
        } else {
            schema.insert(
                "anyOf".to_owned(),
                Value::Array(
                    types
                        .into_iter()
                        .map(|kind| {
                            Value::Object(Map::from_iter([(
                                "type".to_owned(),
                                Value::String(kind.to_owned()),
                            )]))
                        })
                        .collect(),
                ),
            );
        }
    }

    let note = allowed_values_note(&values);
    let description = schema.get("description").and_then(Value::as_str);
    schema.insert(
        "description".to_owned(),
        Value::String(append_description(description, &note)),
    );
    state.carries_allowed_values_note = true;
}

fn infer_literal_types(values: &[Value]) -> Option<Vec<&'static str>> {
    let number_type = if values
        .iter()
        .filter_map(Value::as_f64)
        .all(|number| number.fract() == 0.0)
    {
        "integer"
    } else {
        "number"
    };
    let mut types = Vec::with_capacity(3);
    for value in values {
        let kind = match value {
            Value::Null => continue,
            Value::String(_) => "string",
            Value::Bool(_) => "boolean",
            Value::Number(_) => number_type,
            Value::Object(_) | Value::Array(_) => return None,
        };
        if !types.contains(&kind) {
            types.push(kind);
        }
    }
    (!types.is_empty()).then_some(types)
}

fn append_description(description: Option<&str>, note: &str) -> String {
    match description {
        Some(existing) if !existing.is_empty() => format!("{existing} {note}"),
        _ => note.to_owned(),
    }
}

fn allowed_values_note(values: &[Value]) -> String {
    let mut note = String::from(if values.len() == 1 {
        "Must be "
    } else {
        "Must be one of: "
    });
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            note.push_str(", ");
        }
        write_js_value(value, &mut note);
    }
    note.push('.');
    note
}

#[cfg(test)]
mod tests {
    use super::{GeminiEnumState, to_gemini_enum};
    use serde_json::json;

    #[test]
    fn keeps_nonempty_string_enums_and_converts_null_to_nullable() {
        let mut schema = json!({"enum": ["fast", "safe", null]});
        let mut state = GeminiEnumState::default();

        to_gemini_enum(&mut schema, &mut state);

        assert_eq!(
            schema,
            json!({"enum": ["fast", "safe"], "type": "string", "nullable": true})
        );
        assert!(!state.carries_allowed_values_note());
    }

    #[test]
    fn mixed_literals_drop_enum_infer_types_and_append_existing_description() {
        let mut schema = json!({"description": "Choose carefully.", "enum": ["one", 2, true]});
        let mut state = GeminiEnumState::default();

        to_gemini_enum(&mut schema, &mut state);

        assert_eq!(
            schema,
            json!({
                "description": "Choose carefully. Must be one of: \"one\", 2, true.",
                "anyOf": [{"type": "string"}, {"type": "integer"}, {"type": "boolean"}]
            })
        );
        assert!(state.carries_allowed_values_note());
    }

    #[test]
    fn typed_integer_enum_is_removed_without_overwriting_existing_type() {
        let mut schema = json!({"type": "number", "enum": [1, 2.5], "description": "Range."});
        let mut state = GeminiEnumState::default();

        to_gemini_enum(&mut schema, &mut state);

        assert_eq!(
            schema,
            json!({"type": "number", "description": "Range. Must be one of: 1, 2.5."})
        );
    }

    #[test]
    fn repeated_normalization_preserves_one_note_and_node_state() {
        let mut schema = json!({"enum": ["", null]});
        let mut state = GeminiEnumState::default();

        to_gemini_enum(&mut schema, &mut state);
        let once = schema.clone();
        to_gemini_enum(&mut schema, &mut state);

        assert_eq!(schema, once);
        assert_eq!(schema["description"], "Must be one of: \"\", null.");
        assert!(state.carries_allowed_values_note());
    }

    #[test]
    fn empty_or_non_array_enum_is_unchanged() {
        let mut schema = json!({"enum": []});
        let mut state = GeminiEnumState::default();
        to_gemini_enum(&mut schema, &mut state);
        assert_eq!(schema, json!({"enum": []}));
        assert!(!state.carries_allowed_values_note());
    }
}
