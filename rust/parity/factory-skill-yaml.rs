//! YAML subset for the native Factory catalog. Refuse syntax whose diagnostics or
//! tag/alias behavior differ from the original parser rather than inventing them.

use saphyr::{Scalar, Yaml, YamlLoader};
use saphyr_parser::{Event, Parser, Span, SpannedEventReceiver};
use serde_json::{Map, Number, Value};

#[derive(Default)]
struct Document<'a> {
    loader: YamlLoader<'a, Yaml<'a>>,
    // A mapping tracks whether its next child is a key; a sequence has no keys.
    collections: Vec<Option<bool>>,
    keys: usize,
    unsupported: bool,
}

impl Document<'_> {
    fn child(&mut self, scalar: bool) {
        if let Some(Some(key)) = self.collections.last_mut() {
            if *key {
                self.keys += 1;
                self.unsupported |= !scalar;
            }
            *key = !*key;
        }
    }
}

impl<'a> SpannedEventReceiver<'a> for Document<'a> {
    fn on_event(&mut self, event: Event<'a>, span: Span) {
        if self.unsupported {
            return;
        }
        match &event {
            Event::Alias(_) => self.unsupported = true,
            Event::Scalar(_, _, anchor, tag) => {
                self.child(true);
                self.unsupported |= *anchor != 0 || tag.is_some();
            }
            Event::MappingStart(anchor, tag) | Event::SequenceStart(anchor, tag) => {
                self.child(false);
                self.unsupported |= *anchor != 0 || tag.is_some() || self.collections.len() == 128;
                self.collections.push(match event {
                    Event::MappingStart(..) => Some(true),
                    _ => None,
                });
            }
            Event::MappingEnd | Event::SequenceEnd => {
                self.collections.pop();
            }
            _ => {}
        }
        if !self.unsupported {
            self.loader.on_event(event, span);
        }
    }
}

pub(super) fn decode(yaml: &str) -> Option<Value> {
    let mut doc = Document::default();
    Parser::new_from_str(yaml).load(&mut doc, true).ok()?;
    if doc.unsupported {
        return None;
    }
    let mut keys = doc.keys;
    let value = match doc.loader.into_documents().as_slice() {
        [] => Value::Null,
        [value] => convert(value, &mut keys)?,
        _ => return None,
    };
    // The loader overwrites duplicate mapping entries. JavaScript rejects them.
    (keys == 0).then_some(value)
}

fn convert(node: &Yaml<'_>, keys: &mut usize) -> Option<Value> {
    Some(match node {
        Yaml::Value(Scalar::Null) => Value::Null,
        Yaml::Value(Scalar::Boolean(value)) => Value::Bool(*value),
        Yaml::Value(Scalar::Integer(value)) if value.unsigned_abs() <= 9_007_199_254_740_991 => {
            Value::Number(Number::from(*value))
        }
        Yaml::Value(Scalar::Integer(value)) => Value::Number(Number::from_f64(*value as f64)?),
        Yaml::Value(Scalar::FloatingPoint(value)) => {
            Number::from_f64(value.0).map_or(Value::Null, Value::Number)
        }
        Yaml::Value(Scalar::String(value)) => Value::String(value.to_string()),
        Yaml::Sequence(items) => Value::Array(
            items
                .iter()
                .map(|item| convert(item, keys))
                .collect::<Option<_>>()?,
        ),
        Yaml::Mapping(entries) => {
            *keys -= entries.len();
            let mut map = Map::with_capacity(entries.len());
            for (key, value) in entries {
                let Yaml::Value(Scalar::String(key)) = key else {
                    return None;
                };
                map.insert(key.to_string(), convert(value, keys)?);
            }
            Value::Object(map)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::decode;
    use serde_json::json;

    #[test]
    fn parses_nested_frontmatter_with_quoted_and_block_scalars() {
        assert_eq!(
            decode(
                "name: skill\nmetadata:\n  visible: true\n  labels: ['yes', 'no']\ndescription: >-\n  Plan before\n  acting.\n"
            ),
            Some(
                json!({"name":"skill", "metadata":{"visible":true,"labels":["yes","no"]}, "description":"Plan before acting."})
            ),
        );
    }

    #[test]
    fn does_not_silently_accept_duplicate_keys_or_expand_aliases() {
        assert_eq!(decode("metadata: {owner: Alice, owner: Bob}"), None);
        assert_eq!(decode("name: &a skill\ndescription: *a"), None);
    }
}
