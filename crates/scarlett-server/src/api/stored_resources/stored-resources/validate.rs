use serde_json::{Map, Value};

use super::kind::Kind;

const CHANGE_MESSAGE_LIMIT: usize = 500;
const VALUE_OPERATORS: [&str; 12] = [
    "equals",
    "not_equals",
    "contains",
    "not_contains",
    "greater_than",
    "less_than",
    "greater_than_or_equal",
    "less_than_or_equal",
    "in",
    "not_in",
    "exists",
    "not_exists",
];
const ARRAY_OPERATORS: [&str; 2] = ["some", "every"];
const SCORER_TYPES: [&str; 12] = [
    "llm-judge",
    "answer-relevancy",
    "answer-similarity",
    "bias",
    "context-precision",
    "context-relevance",
    "faithfulness",
    "hallucination",
    "noise-sensitivity",
    "prompt-alignment",
    "tool-call-accuracy",
    "toxicity",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Issue {
    path: String,
    pub(super) message: String,
    aborts: bool,
}

impl Issue {
    pub(super) fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            aborts: true,
        }
    }

    fn refinement(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            aborts: false,
            ..Self::new(path, message)
        }
    }

    pub(super) fn field(&self) -> &str {
        if self.path.is_empty() {
            "root"
        } else {
            &self.path
        }
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

pub(super) fn type_name(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

pub(super) fn mismatch(path: &str, expected: &str, value: Option<&Value>) -> Issue {
    Issue::new(
        path,
        format!(
            "Invalid input: expected {expected}, received {}",
            type_name(value)
        ),
    )
}

pub(super) fn bad_option<'a>(path: &str, options: impl IntoIterator<Item = &'a str>) -> Issue {
    let options = options
        .into_iter()
        .map(|option| format!("\"{option}\""))
        .collect::<Vec<_>>()
        .join("|");
    Issue::new(path, format!("Invalid option: expected one of {options}"))
}

type Parsed = Result<Value, Vec<Issue>>;

fn string(path: &str, value: Option<&Value>) -> Parsed {
    match value {
        Some(Value::String(_)) => Ok(value.cloned().unwrap_or_default()),
        _ => Err(vec![mismatch(path, "string", value)]),
    }
}

fn number(path: &str, value: Option<&Value>) -> Parsed {
    match value {
        Some(Value::Number(number)) => Ok(Value::Number(number.clone())),
        _ => Err(vec![mismatch(path, "number", value)]),
    }
}

fn record(path: &str, value: Option<&Value>) -> Parsed {
    match value {
        Some(Value::Object(object)) => Ok(Value::Object(object.clone())),
        _ => Err(vec![mismatch(path, "record", value)]),
    }
}

fn option(path: &str, value: Option<&Value>, options: &[&str]) -> Parsed {
    match value {
        Some(Value::String(text)) if options.contains(&text.as_str()) => {
            Ok(Value::String(text.clone()))
        }
        _ => Err(vec![bad_option(path, options.iter().copied())]),
    }
}

struct Object<'a> {
    path: &'a str,
    source: &'a Map<String, Value>,
    kept: Map<String, Value>,
    issues: Vec<Issue>,
}

impl<'a> Object<'a> {
    fn open(path: &'a str, value: Option<&'a Value>) -> Result<Self, Vec<Issue>> {
        match value {
            Some(Value::Object(source)) => Ok(Self {
                path,
                source,
                kept: Map::new(),
                issues: Vec::new(),
            }),
            _ => Err(vec![mismatch(path, "object", value)]),
        }
    }

    fn required(&mut self, key: &str, parse: impl FnOnce(&str, Option<&Value>) -> Parsed) {
        match parse(&join(self.path, key), self.source.get(key)) {
            Ok(value) => {
                self.kept.insert(key.to_owned(), value);
            }
            Err(issues) => self.issues.extend(issues),
        }
    }

    fn optional(&mut self, key: &str, parse: impl FnOnce(&str, Option<&Value>) -> Parsed) {
        if self.source.contains_key(key) {
            self.required(key, parse);
        }
    }

    fn field(
        &mut self,
        key: &str,
        required: bool,
        parse: impl FnOnce(&str, Option<&Value>) -> Parsed,
    ) {
        if required {
            self.required(key, parse);
        } else {
            self.optional(key, parse);
        }
    }

    fn close(self) -> Parsed {
        if self.issues.is_empty() {
            Ok(Value::Object(self.kept))
        } else {
            Err(self.issues)
        }
    }
}

fn array(
    path: &str,
    value: Option<&Value>,
    parse: impl Fn(&str, Option<&Value>) -> Parsed,
) -> Parsed {
    let Some(Value::Array(items)) = value else {
        return Err(vec![mismatch(path, "array", value)]);
    };
    let mut kept = Vec::with_capacity(items.len());
    let mut issues = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match parse(&join(path, &index.to_string()), Some(item)) {
            Ok(item) => kept.push(item),
            Err(found) => issues.extend(found),
        }
    }
    if issues.is_empty() {
        Ok(Value::Array(kept))
    } else {
        Err(issues)
    }
}

fn entries(
    path: &str,
    value: Option<&Value>,
    parse: impl Fn(&str, Option<&Value>) -> Parsed,
) -> Parsed {
    let Some(Value::Object(source)) = value else {
        return Err(vec![mismatch(path, "record", value)]);
    };
    let mut kept = Map::new();
    let mut issues = Vec::new();
    for (key, item) in source {
        match parse(&join(path, key), Some(item)) {
            Ok(item) => {
                kept.insert(key.clone(), item);
            }
            Err(found) => issues.extend(found),
        }
    }
    if issues.is_empty() {
        Ok(Value::Object(kept))
    } else {
        Err(issues)
    }
}

fn union(path: &str, first: Parsed, second: impl FnOnce() -> Parsed) -> Parsed {
    let first = match first {
        Ok(value) => return Ok(value),
        Err(issues) => issues,
    };
    let second = match second() {
        Ok(value) => return Ok(value),
        Err(issues) => issues,
    };
    let reported = |issues: &[Issue]| issues.iter().all(|issue| !issue.aborts);
    match (reported(&first), reported(&second)) {
        (true, false) => Err(first),
        (false, true) => Err(second),
        _ => Err(vec![Issue::new(path, "Invalid input")]),
    }
}

fn logic(path: &str, value: Option<&Value>) -> Parsed {
    option(path, value, &["AND", "OR"])
}

fn element_condition(path: &str, value: Option<&Value>) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.required("field", string);
    object.required("operator", |path, value| {
        option(path, value, &VALUE_OPERATORS)
    });
    object.optional("value", |_, value| Ok(value.cloned().unwrap_or_default()));
    let unknown = object
        .source
        .keys()
        .filter(|key| !matches!(key.as_str(), "field" | "operator" | "value"))
        .map(|key| format!("\"{key}\""))
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        let label = if unknown.len() == 1 { "key" } else { "keys" };
        object.issues.push(Issue::new(
            path,
            format!("Unrecognized {label}: {}", unknown.join(", ")),
        ));
    }
    object.close()
}

fn element_group(path: &str, value: Option<&Value>) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.required("operator", logic);
    object.required("conditions", |path, value| {
        array(path, value, element_condition)
    });
    object.close()
}

fn rule(path: &str, value: Option<&Value>) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.required("field", string);
    object.required("operator", |path, value| {
        let options = VALUE_OPERATORS
            .into_iter()
            .chain(ARRAY_OPERATORS)
            .collect::<Vec<_>>();
        option(path, value, &options)
    });
    object.optional("value", |_, value| Ok(value.cloned().unwrap_or_default()));
    let on_elements = object
        .kept
        .get("operator")
        .and_then(Value::as_str)
        .is_some_and(|operator| ARRAY_OPERATORS.contains(&operator));
    if object.issues.is_empty()
        && on_elements
        && let Err(issues) = element_group(&join(path, "value"), object.source.get("value"))
    {
        object.issues.extend(
            issues
                .into_iter()
                .map(|issue| Issue::refinement(issue.path, issue.message)),
        );
    }
    object.close()
}

fn rule_group(path: &str, value: Option<&Value>, nested: u8) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.required("operator", logic);
    object.required("conditions", |path, value| {
        array(path, value, |path, value| match nested.checked_sub(1) {
            None => rule(path, value),
            Some(nested) => union(path, rule(path, value), || rule_group(path, value, nested)),
        })
    });
    object.close()
}

fn server(path: &str, value: Option<&Value>) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.required("type", |path, value| {
        option(path, value, &["stdio", "http"])
    });
    object.optional("command", string);
    object.optional("args", |path, value| array(path, value, string));
    object.optional("env", |path, value| entries(path, value, string));
    object.optional("url", string);
    object.optional("timeout", number);
    object.close()
}

fn model(path: &str, value: Option<&Value>) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.required("provider", string);
    object.required("name", string);
    let source = object.source;
    object.close().map(|_| Value::Object(source.clone()))
}

fn score_range(path: &str, value: Option<&Value>) -> Parsed {
    let mut object = Object::open(path, value)?;
    object.optional("min", number);
    object.optional("max", number);
    object.close()
}

fn literal(value: Option<&Value>, expected: &str) -> Parsed {
    match value {
        Some(Value::String(text)) if text == expected => Ok(Value::String(text.clone())),
        _ => Err(vec![Issue::new("", "Invalid input")]),
    }
}

fn rate(path: &str, value: Option<&Value>) -> Parsed {
    let parsed = number(path, value)?;
    let rate = parsed.as_f64().unwrap_or_default();
    if rate < 0.0 {
        Err(vec![Issue::refinement(
            path,
            "Too small: expected number to be >=0",
        )])
    } else if rate > 1.0 {
        Err(vec![Issue::refinement(
            path,
            "Too big: expected number to be <=1",
        )])
    } else {
        Ok(parsed)
    }
}

fn sampling(path: &str, value: Option<&Value>) -> Parsed {
    let none = Object::open(path, value).and_then(|mut object| {
        object.required("type", |_, value| literal(value, "none"));
        object.close()
    });
    union(path, none, || {
        let mut object = Object::open(path, value)?;
        object.required("type", |_, value| literal(value, "ratio"));
        object.required("rate", rate);
        object.close()
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Write {
    Create,
    Update,
}

pub(super) fn config(kind: Kind, write: Write, body: Option<&Value>) -> Parsed {
    let empty = Value::Object(Map::new());
    let body = match (body, write) {
        (None, Write::Update) => Some(&empty),
        (body, _) => body,
    };
    let mut object = Object::open("", body)?;
    fields(kind, write == Write::Create, &mut object);
    object.close()
}

fn fields(kind: Kind, create: bool, object: &mut Object<'_>) {
    if create {
        object.optional("id", string);
    }
    object.optional("authorId", string);
    object.optional("metadata", record);
    object.field("name", create, string);
    object.optional("description", string);
    match kind {
        Kind::Mcp => object.field("servers", create, |path, value| {
            entries(path, value, server)
        }),
        Kind::Prompt => {
            object.field("content", create, string);
            object.optional("rules", |path, value| rule_group(path, value, 2));
            object.optional("requestContextSchema", record);
        }
        Kind::Scorer => {
            object.field("type", create, |path, value| {
                option(path, value, &SCORER_TYPES)
            });
            object.optional("model", model);
            object.optional("instructions", string);
            object.optional("scoreRange", score_range);
            object.optional("presetConfig", record);
            object.optional("defaultSampling", sampling);
        }
    }
}

/// Validates a version snapshot before it is inserted. Required config fields are
/// checked with the create schema; unknown keys are ignored, as on PATCH.
pub(super) fn snapshot(kind: Kind, snapshot: &Map<String, Value>) -> Result<(), Vec<Issue>> {
    let mut object = Object {
        path: "",
        source: snapshot,
        kept: Map::new(),
        issues: Vec::new(),
    };
    fields(kind, true, &mut object);
    object.close().map(|_| ())
}

pub(super) fn change_message(body: Option<&Value>) -> Result<Option<String>, Vec<Issue>> {
    let Some(body) = body else {
        return Ok(None);
    };
    let mut object = Object::open("", Some(body))?;
    object.optional("changeMessage", |path, value| {
        let parsed = string(path, value)?;
        if parsed
            .as_str()
            .is_some_and(|text| text.chars().count() > CHANGE_MESSAGE_LIMIT)
        {
            return Err(vec![Issue::refinement(
                path,
                "Too big: expected string to have <=500 characters",
            )]);
        }
        Ok(parsed)
    });
    object
        .close()
        .map(|value| value["changeMessage"].as_str().map(str::to_owned))
}

pub(super) const NUL_REFUSED: &str = "Invalid input: NUL characters are not supported";

pub(super) fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(contains_nul),
        Value::Object(object) => object
            .iter()
            .any(|(key, value)| key.contains('\0') || contains_nul(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

pub(super) fn same(left: Option<&Value>, right: Option<&Value>) -> bool {
    let present = |value: Option<&Value>| value.is_some_and(|value| !value.is_null());
    match (left, right) {
        (Some(Value::Number(left)), Some(Value::Number(right))) => {
            left == right || left.as_f64() == right.as_f64()
        }
        (Some(Value::Array(left)), Some(Value::Array(right))) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| same(Some(left), Some(right)))
        }
        (Some(Value::Object(left)), Some(Value::Object(right))) => {
            left.len() == right.len()
                && left.iter().all(|(key, left)| {
                    right
                        .get(key)
                        .is_some_and(|right| same(Some(left), Some(right)))
                })
        }
        (left, right) if !present(left) || !present(right) => present(left) == present(right),
        (left, right) => left == right,
    }
}
