//! YAML decoding for Factory skills, matching @mastra/core's validateSkillContent
//! path through yaml.parse (`workspace-skills-38OY32_b.js:1488-1534,1737-1750`).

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
    fn child(&mut self, _scalar: bool) {
        if let Some(Some(key)) = self.collections.last_mut() {
            if *key {
                self.keys += 1;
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
            Event::Alias(_) => self.child(true),
            Event::Scalar(..) => self.child(true),
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                self.child(false);
                self.unsupported |= self.collections.len() == 128;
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
                map.insert(key_string(key)?, convert(value, keys)?);
            }
            Value::Object(map)
        }
        Yaml::Tagged(_, node) => return convert(node, keys),
        _ => return None,
    })
}

fn key_string(node: &Yaml<'_>) -> Option<String> {
    Some(match node {
        Yaml::Value(Scalar::Null) => "null".into(),
        Yaml::Value(Scalar::Boolean(value)) => value.to_string(),
        Yaml::Value(Scalar::Integer(value)) => value.to_string(),
        Yaml::Value(Scalar::FloatingPoint(value)) => {
            ryu_js::Buffer::new().format(value.0).to_owned()
        }
        Yaml::Value(Scalar::String(value)) => value.to_string(),
        Yaml::Tagged(_, node) => return key_string(node),
        Yaml::Sequence(items) => format!(
            "[ {} ]",
            items
                .iter()
                .map(key_string)
                .collect::<Option<Vec<_>>>()?
                .join(", ")
        ),
        Yaml::Mapping(entries) => format!(
            "{{ {} }}",
            entries
                .iter()
                .map(|(key, value)| Some(format!("{}: {}", key_string(key)?, key_string(value)?)))
                .collect::<Option<Vec<_>>>()?
                .join(", ")
        ),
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
    fn matches_yaml_aliases_and_explicit_scalar_tags() {
        assert_eq!(
            decode("name: &a skill\ndescription: *a"),
            Some(json!({"name":"skill","description":"skill"}))
        );
        assert_eq!(decode("name: !!str 123"), Some(json!({"name":"123"})));
        assert_eq!(decode("name: !custom value"), Some(json!({"name":"value"})));
        assert_eq!(
            decode("? [one, two]\n: value"),
            Some(json!({"[ one, two ]":"value"}))
        );
    }

    #[test]
    fn rejects_duplicate_keys() {
        assert_eq!(decode("metadata: {owner: Alice, owner: Bob}"), None);
    }
}
