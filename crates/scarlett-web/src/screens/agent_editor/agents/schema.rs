use serde_json::{Map, Value, json};

pub(crate) const MAX_DEPTH: usize = 5;
pub(crate) const KINDS: [(&str, &str); 6] = [
    ("string", "String"),
    ("number", "Number"),
    ("boolean", "Boolean"),
    ("text", "Text"),
    ("object", "Object"),
    ("array", "Array"),
];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Variable {
    pub key: u64,
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    pub optional: bool,
    pub children: Vec<Self>,
    extra: Map<String, Value>,
}

impl Variable {
    pub(crate) fn blank(key: u64) -> Self {
        Self {
            key,
            name: String::new(),
            kind: "string".into(),
            nullable: false,
            optional: false,
            children: Vec::new(),
            extra: Map::new(),
        }
    }

    pub(crate) fn nests(&self) -> bool {
        matches!(self.kind.as_str(), "object" | "array")
    }

    pub(crate) fn set_kind(&mut self, kind: &str) {
        if self.kind != kind {
            self.kind = kind.into();
            self.extra.remove("enum");
            if !self.nests() {
                self.children.clear();
            }
        }
    }

    fn schema(&self) -> Value {
        let mut schema = self.extra.clone();
        let base = if self.kind == "text" {
            "string"
        } else {
            self.kind.as_str()
        };
        schema.insert(
            "type".into(),
            if self.nullable {
                json!([base, "null"])
            } else {
                json!(base)
            },
        );
        if !self.children.is_empty() {
            let Value::Object(nested) = object_schema(&self.children) else {
                return Value::Object(schema);
            };
            if self.kind == "array" {
                schema.insert("items".into(), Value::Object(nested));
            } else {
                schema.extend(nested.into_iter().filter(|(key, _)| key != "type"));
            }
        }
        Value::Object(schema)
    }
}

pub(crate) fn object_schema(fields: &[Variable]) -> Value {
    let named = || fields.iter().filter(|field| !field.name.trim().is_empty());
    let properties: Map<String, Value> = named()
        .map(|field| (field.name.trim().to_owned(), field.schema()))
        .collect();
    let required: Vec<&str> = named()
        .filter(|field| !field.optional)
        .map(|field| field.name.trim())
        .collect();
    let mut schema = Map::from_iter([
        ("type".to_owned(), json!("object")),
        ("properties".to_owned(), Value::Object(properties)),
    ]);
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    Value::Object(schema)
}

static NULL: Value = Value::Null;

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value.get(key) {
        Some(value) => value,
        None => &NULL,
    }
}

pub(crate) fn read_fields(schema: &Value, next: &mut u64) -> Vec<Variable> {
    let required = schema.get("required").and_then(Value::as_array);
    schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, property)| {
            let (kind, nullable) = kind_of(property);
            let nested = if kind == "array" {
                field(property, "items")
            } else {
                property
            };
            *next += 1;
            let key = *next;
            let children = read_fields(nested, next);
            let mut extra = match property.as_object() {
                Some(object) => object.clone(),
                None => Map::new(),
            };
            extra.remove("type");
            extra.remove("required");
            extra.remove("properties");
            if !children.is_empty() {
                extra.remove("items");
            }
            Variable {
                key,
                name: name.clone(),
                kind,
                nullable,
                optional: !required
                    .is_some_and(|required| required.iter().any(|entry| entry == name)),
                children,
                extra,
            }
        })
        .collect()
}

fn kind_of(property: &Value) -> (String, bool) {
    match property.get("type") {
        Some(Value::Array(kinds)) => {
            let kind = match kinds
                .iter()
                .filter_map(Value::as_str)
                .find(|kind| *kind != "null")
            {
                Some(kind) => normal_kind(kind),
                None => "string",
            };
            (kind.to_owned(), kinds.iter().any(|kind| kind == "null"))
        }
        Some(Value::String(kind)) => (normal_kind(kind).to_owned(), false),
        _ => ("string".to_owned(), false),
    }
}

fn normal_kind(kind: &str) -> &str {
    if kind == "integer" { "number" } else { kind }
}

pub(crate) fn problem(fields: &[Variable]) -> Option<String> {
    fields.iter().enumerate().find_map(|(index, field)| {
        let name = field.name.trim();
        if !name.is_empty()
            && fields
                .get(..index)
                .is_some_and(|earlier| earlier.iter().any(|field| field.name.trim() == name))
        {
            return Some(format!("Variable \"{name}\" is defined more than once"));
        }
        if name.is_empty() && !field.children.is_empty() {
            return Some("A variable with nested variables needs a name".to_owned());
        }
        problem(&field.children)
    })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Choice {
    pub path: String,
    pub kind: String,
    pub options: Vec<Value>,
    pub items: Value,
}

pub(crate) fn choices(schema: &Value) -> Vec<Choice> {
    let mut found = Vec::new();
    collect(schema, "", &mut found);
    found
}

fn collect(schema: &Value, prefix: &str, found: &mut Vec<Choice>) {
    for (name, property) in schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let (kind, _) = kind_of(property);
        if kind == "object" {
            collect(property, &path, found);
        }
        found.push(Choice {
            path,
            kind,
            options: match property.get("enum").and_then(Value::as_array) {
                Some(options) => options.clone(),
                None => Vec::new(),
            },
            items: field(property, "items").clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_variables_become_the_upstream_schema_and_come_back() {
        let schema = json!({
            "type": "object",
            "properties": {
                "city": {"type": "string", "enum": ["Oslo", "Rome"]},
                "orders": {"type": "array", "items": {
                    "type": "object",
                    "properties": {"total": {"type": ["number", "null"]}},
                    "required": ["total"]
                }},
                "user": {"type": "object", "properties": {"admin": {"type": "boolean"}}}
            },
            "required": ["city", "orders"]
        });
        let fields = read_fields(&schema, &mut 0);
        assert_eq!(object_schema(&fields), schema);
        assert!(fields[2].optional);
        assert!(fields[1].children[0].nullable);
    }

    #[test]
    fn blank_rows_are_not_sent_and_text_is_a_string() {
        let mut text = Variable::blank(1);
        text.name = "bio".into();
        text.set_kind("text");
        text.optional = true;
        assert_eq!(
            object_schema(&[text, Variable::blank(2)]),
            json!({"type": "object", "properties": {"bio": {"type": "string"}}})
        );
    }

    #[test]
    fn repeated_names_are_rejected_at_any_level() {
        let schema = json!({"properties": {"user": {"type": "object", "properties": {"a": {"type": "string"}}}}});
        let mut fields = read_fields(&schema, &mut 0);
        assert_eq!(problem(&fields), None);
        let twin = fields[0].children[0].clone();
        fields[0].children.push(twin);
        assert_eq!(
            problem(&fields).as_deref(),
            Some("Variable \"a\" is defined more than once")
        );
    }

    #[test]
    fn conditions_offer_dotted_paths() {
        let schema = json!({"properties": {"user": {"type": "object", "properties": {"tier": {"type": "string", "enum": ["a"]}}}}});
        let paths: Vec<_> = choices(&schema)
            .into_iter()
            .map(|choice| choice.path)
            .collect();
        assert_eq!(paths, ["user.tier", "user"]);
    }
}
