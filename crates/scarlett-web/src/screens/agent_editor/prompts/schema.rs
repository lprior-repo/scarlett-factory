use serde_json::{Map, Value, json};

pub(super) const MAX_DEPTH: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FieldType {
    String,
    Number,
    Boolean,
    Text,
    Object,
    Array,
}

impl FieldType {
    pub(super) const ALL: [Self; 6] = [
        Self::String,
        Self::Number,
        Self::Boolean,
        Self::Text,
        Self::Object,
        Self::Array,
    ];

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Text => "text",
            Self::Object => "object",
            Self::Array => "array",
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Number => "Number",
            Self::Boolean => "Boolean",
            Self::Text => "Text",
            Self::Object => "Object",
            Self::Array => "Array",
        }
    }

    const fn schema_type(self) -> &'static str {
        match self {
            Self::Text => "string",
            other => other.id(),
        }
    }

    pub(super) fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    fn from_schema(name: &str) -> Self {
        match name {
            "number" | "integer" => Self::Number,
            "boolean" => Self::Boolean,
            "object" => Self::Object,
            "array" => Self::Array,
            _ => Self::String,
        }
    }

    pub(super) const fn nests(self) -> bool {
        matches!(self, Self::Object | Self::Array)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Variable {
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) kind: FieldType,
    pub(super) nullable: bool,
    pub(super) optional: bool,
    pub(super) properties: Option<Vec<Variable>>,
    pub(super) items: Option<Box<Variable>>,
    pub(super) original: Option<Box<Value>>,
    pub(super) original_projection: Option<Box<Value>>,
}

impl Default for Variable {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: None,
            kind: FieldType::String,
            nullable: false,
            optional: false,
            properties: None,
            items: None,
            original: None,
            original_projection: None,
        }
    }
}

impl Variable {
    pub(super) fn set_kind(&mut self, kind: FieldType) {
        if self.kind != kind {
            self.drop_unfit_keys(self.kind, kind);
        }
        self.kind = kind;
        match kind {
            FieldType::Object => {
                self.properties.get_or_insert_default();
            }
            FieldType::Array => {
                self.items.get_or_insert_with(|| {
                    Box::new(Self {
                        name: "items".into(),
                        kind: FieldType::Object,
                        properties: Some(Vec::new()),
                        ..Self::default()
                    })
                });
            }
            FieldType::String | FieldType::Number | FieldType::Boolean | FieldType::Text => {}
        }
    }

    pub(super) fn children(&self) -> &[Self] {
        let properties = match self.kind {
            FieldType::Object => self.properties.as_deref(),
            FieldType::Array => self
                .items
                .as_deref()
                .and_then(|items| items.properties.as_deref()),
            _ => None,
        };
        match properties {
            Some(properties) => properties,
            None => &[],
        }
    }

    fn drop_unfit_keys(&mut self, previous: FieldType, kind: FieldType) {
        let Some(original) = self.original.as_deref_mut().and_then(Value::as_object_mut) else {
            return;
        };
        original.retain(|key, value| {
            if matches!(
                key.as_str(),
                "type" | "title" | "description" | "deprecated" | "readOnly" | "writeOnly"
            ) || key.starts_with("x-")
            {
                return true;
            }
            match key.as_str() {
                "format" => previous.schema_type() == kind.schema_type(),
                "default" | "const" => matches_kind(kind, value),
                "enum" | "examples" => value
                    .as_array()
                    .is_some_and(|values| values.iter().all(|value| matches_kind(kind, value))),
                key => keyword_fits(kind, key),
            }
        });
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Self>> {
        match self.kind {
            FieldType::Object => Some(self.properties.get_or_insert_default()),
            FieldType::Array => self
                .items
                .as_deref_mut()
                .map(|items| items.properties.get_or_insert_default()),
            _ => None,
        }
    }

    fn to_schema(&self) -> Value {
        let current = self.generated_schema();
        let output = self.schema(true);
        let (Some(original), Some(projection)) = (
            self.original.as_deref(),
            self.original_projection.as_deref(),
        ) else {
            return output;
        };
        if current == *projection {
            return original.clone();
        }
        merge_schema(original, projection, &current, &output)
    }

    fn generated_schema(&self) -> Value {
        self.schema(false)
    }

    fn schema(&self, preserve: bool) -> Value {
        let base = self.kind.schema_type();
        let mut property = Map::new();
        property.insert(
            "type".into(),
            if self.nullable {
                json!([base, "null"])
            } else {
                json!(base)
            },
        );
        if let Some(description) = self.description.as_deref().filter(|text| !text.is_empty()) {
            property.insert("description".into(), json!(description));
        }
        if self.kind == FieldType::Object
            && let Some(children) = self.properties.as_ref().filter(|list| !list.is_empty())
        {
            let (properties, required) = properties_and_required(children, preserve);
            property.insert("properties".into(), Value::Object(properties));
            if !required.is_empty() {
                property.insert("required".into(), Value::Array(required));
            }
        }
        if self.kind == FieldType::Array
            && let Some(items) = &self.items
        {
            property.insert(
                "items".into(),
                if preserve {
                    items.to_schema()
                } else {
                    items.generated_schema()
                },
            );
        }
        Value::Object(property)
    }

    fn from_property(name: &str, property: &Value, optional: bool) -> Self {
        let (kind, nullable) = property_type(property);
        let mut variable = Self {
            name: name.to_owned(),
            description: property
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            kind: FieldType::from_schema(kind),
            nullable,
            optional,
            properties: property.get("properties").map(|_| variables(property)),
            items: property
                .get("items")
                .filter(|items| items.is_object())
                .map(|items| Box::new(Self::from_property("", items, false))),
            original: Some(Box::new(property.clone())),
            original_projection: None,
        };
        variable.original_projection = Some(Box::new(variable.generated_schema()));
        variable
    }
}

fn matches_kind(kind: FieldType, value: &Value) -> bool {
    match kind {
        FieldType::Number => value.is_number(),
        FieldType::Boolean => value.is_boolean(),
        FieldType::String | FieldType::Text => value.is_string(),
        FieldType::Object => value.is_object(),
        FieldType::Array => value.is_array(),
    }
}

fn keyword_fits(kind: FieldType, key: &str) -> bool {
    match kind {
        FieldType::Number => matches!(
            key,
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" | "multipleOf"
        ),
        FieldType::String | FieldType::Text => matches!(
            key,
            "minLength" | "maxLength" | "pattern" | "contentEncoding" | "contentMediaType"
        ),
        FieldType::Array => matches!(
            key,
            "items" | "minItems" | "maxItems" | "uniqueItems" | "contains" | "prefixItems"
        ),
        FieldType::Object => matches!(
            key,
            "properties"
                | "required"
                | "additionalProperties"
                | "patternProperties"
                | "minProperties"
                | "maxProperties"
                | "propertyNames"
        ),
        FieldType::Boolean => false,
    }
}

fn merge_schema(original: &Value, before: &Value, current: &Value, output: &Value) -> Value {
    let (Some(original), Some(before), Some(current), Some(output)) = (
        original.as_object(),
        before.as_object(),
        current.as_object(),
        output.as_object(),
    ) else {
        return output.clone();
    };
    let mut merged = original.clone();
    for key in ["type", "description", "properties", "required", "items"] {
        if before.get(key) != current.get(key) {
            match output.get(key) {
                Some(value) => {
                    merged.insert(key.into(), value.clone());
                }
                None => {
                    merged.remove(key);
                }
            }
        }
    }
    Value::Object(merged)
}

fn property_type(property: &Value) -> (&str, bool) {
    match property.get("type") {
        Some(Value::String(kind)) => (kind, false),
        Some(Value::Array(kinds)) => {
            let mut names = kinds.iter().filter_map(Value::as_str);
            let nullable = kinds.iter().any(|kind| kind == "null");
            (
                match names.find(|kind| *kind != "null") {
                    Some(kind) => kind,
                    None => "string",
                },
                nullable,
            )
        }
        _ => ("string", false),
    }
}

fn properties_and_required(
    variables: &[Variable],
    preserve: bool,
) -> (Map<String, Value>, Vec<Value>) {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for variable in variables
        .iter()
        .filter(|entry| !entry.name.trim().is_empty())
    {
        let property = if preserve {
            variable.to_schema()
        } else {
            variable.generated_schema()
        };
        properties.insert(variable.name.clone(), property);
        if !variable.optional {
            required.push(json!(variable.name));
        }
    }
    (properties, required)
}

pub(super) fn patch_schema(original: &Value, before: &Value, variables: &[Variable]) -> Value {
    let current = editable_schema(variables);
    if current == *before {
        return original.clone();
    }
    merge_schema(original, before, &current, &to_schema(variables))
}

fn container_schema(variables: &[Variable], preserve: bool) -> Value {
    let (properties, required) = properties_and_required(variables, preserve);
    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), Value::Array(required));
    }
    Value::Object(schema)
}

pub(super) fn editable_schema(variables: &[Variable]) -> Value {
    container_schema(variables, false)
}

pub(super) fn to_schema(variables: &[Variable]) -> Value {
    container_schema(variables, true)
}

pub(super) fn variables(schema: &Value) -> Vec<Variable> {
    let required: Vec<&str> = match schema.get("required").and_then(Value::as_array) {
        Some(names) => names.iter().filter_map(Value::as_str).collect(),
        None => Vec::new(),
    };
    match schema.get("properties").and_then(Value::as_object) {
        Some(properties) => properties
            .iter()
            .map(|(name, property)| {
                Variable::from_property(name, property, !required.contains(&name.as_str()))
            })
            .collect(),
        None => Vec::new(),
    }
}

pub(super) fn has_properties(schema: &Value) -> bool {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|properties| !properties.is_empty())
}

fn siblings_mut<'a>(
    variables: &'a mut Vec<Variable>,
    parent: &[usize],
) -> Option<&'a mut Vec<Variable>> {
    match parent.split_first() {
        None => Some(variables),
        Some((index, rest)) => siblings_mut(variables.get_mut(*index)?.children_mut()?, rest),
    }
}

pub(super) fn add(variables: &mut Vec<Variable>, parent: &[usize]) {
    if let Some(siblings) = siblings_mut(variables, parent) {
        siblings.push(Variable::default());
    }
}

pub(super) fn update(
    variables: &mut Vec<Variable>,
    path: &[usize],
    change: impl FnOnce(&mut Variable),
) {
    if let Some((index, parent)) = path.split_last()
        && let Some(variable) =
            siblings_mut(variables, parent).and_then(|siblings| siblings.get_mut(*index))
    {
        change(variable);
    }
}

pub(super) fn remove(variables: &mut Vec<Variable>, path: &[usize]) {
    if let Some((index, parent)) = path.split_last()
        && let Some(siblings) = siblings_mut(variables, parent)
        && *index < siblings.len()
    {
        siblings.remove(*index);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FieldOption {
    pub(super) path: String,
    pub(super) label: String,
    pub(super) kind: String,
    pub(super) choices: Option<Vec<Value>>,
    pub(super) items: Option<Value>,
}

impl FieldOption {
    fn new(path: String, name: &str, property: &Value) -> Self {
        let kind = primary_type(property);
        Self {
            path,
            label: match property
                .get("title")
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
            {
                Some(title) => title.to_owned(),
                None => name.to_owned(),
            },
            choices: property.get("enum").and_then(Value::as_array).cloned(),
            items: (kind == "array")
                .then(|| property.get("items").cloned())
                .flatten(),
            kind: kind.to_owned(),
        }
    }

    pub(super) fn is_array(&self) -> bool {
        self.kind == "array"
    }

    pub(super) fn is_primitive(&self) -> bool {
        is_primitive(&self.kind)
    }
}

pub(super) fn is_primitive(kind: &str) -> bool {
    matches!(kind, "string" | "number" | "boolean" | "integer")
}

pub(super) fn primary_type(property: &Value) -> &str {
    property_type(property).0
}

fn options_in(container: &Value, parent: &str) -> Vec<FieldOption> {
    let Some(properties) = container.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    properties
        .iter()
        .map(|(name, property)| {
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}.{name}")
            };
            FieldOption::new(path, name, property)
        })
        .collect()
}

pub(super) fn field_at(schema: &Value, path: &str) -> Option<FieldOption> {
    let mut container = Some(schema);
    let mut found = None;
    for segment in path.split('.').filter(|segment| !segment.is_empty()) {
        let property = container?.get("properties")?.get(segment)?;
        found = Some((segment, property));
        container = (primary_type(property) == "object").then_some(property);
    }
    found.map(|(name, property)| FieldOption::new(path.to_owned(), name, property))
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FieldLevel {
    pub(super) options: Vec<FieldOption>,
    pub(super) value: String,
}

pub(super) fn field_levels(schema: &Value, path: &str) -> Vec<FieldLevel> {
    let segments: Vec<&str> = path.split('.').filter(|part| !part.is_empty()).collect();
    let mut levels = vec![FieldLevel {
        options: options_in(schema, ""),
        value: match segments.first().copied() {
            Some(first) => first.to_owned(),
            None => String::new(),
        },
    }];
    if levels.first().is_none_or(|level| level.options.is_empty()) {
        return Vec::new();
    }
    let mut container = schema;
    let mut parent = String::new();
    for (index, segment) in segments.iter().enumerate() {
        let Some(property) = container
            .get("properties")
            .and_then(|properties| properties.get(segment))
            .filter(|property| primary_type(property) == "object" && has_properties(property))
        else {
            break;
        };
        if !parent.is_empty() {
            parent.push('.');
        }
        parent.push_str(segment);
        levels.push(FieldLevel {
            options: options_in(property, &parent),
            value: match segments.get(index + 1) {
                Some(next) => format!("{parent}.{next}"),
                None => String::new(),
            },
        });
        container = property;
    }
    levels
}
