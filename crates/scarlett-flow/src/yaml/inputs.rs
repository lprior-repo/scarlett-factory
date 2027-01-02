
use std::cmp::Ordering;
use std::fmt::{self, Display, Write};

use serde::Deserialize;
use serde_json::{Map, Number, Value};

use super::{Source, pointer};
use crate::graph::Graph;
use crate::yaml_guard::Error;

pub const KEY: &str = "$inputs";
pub const MAX_INPUTS: usize = 64;
pub const MAX_ALLOWED: usize = 64;
pub const MAX_NAME_BYTES: usize = 64;
pub const MAX_LENGTH_BOUND: usize = 1_000_000;

const SPEC_KEYS: [&str; 9] = [
    "type",
    "required",
    "default",
    "min_length",
    "max_length",
    "min",
    "max",
    "allowed",
    "description",
];

fn render(message: &dyn Display) -> String {
    let mut text = String::new();
    assert!(write!(text, "{message}").is_ok());
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    String,
    Integer,
    Number,
    Boolean,
    List,
    Object,
}

impl Kind {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "string" => Some(Self::String),
            "integer" => Some(Self::Integer),
            "number" => Some(Self::Number),
            "boolean" => Some(Self::Boolean),
            "list" => Some(Self::List),
            "object" => Some(Self::Object),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::List => "list",
            Self::Object => "object",
        }
    }

    fn sized(self) -> bool {
        matches!(self, Self::String | Self::List | Self::Object)
    }

    fn numeric(self) -> bool {
        matches!(self, Self::Integer | Self::Number)
    }

    fn admits(self, value: &Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Integer => value.as_number().is_some_and(is_integer),
            Self::Number => value.is_number(),
            Self::Boolean => value.is_boolean(),
            Self::List => value.is_array(),
            Self::Object => value.is_object(),
        }
    }
}

fn is_integer(number: &Number) -> bool {
    number.is_i64() || number.is_u64()
}

#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Kind(Kind),
    Short,
    Long,
    Below,
    Above,
    Unordered,
    Disallowed,
}

impl Display for Fault {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kind(kind) => write!(out, "must be a {}", kind.name()),
            Self::Short => out.write_str("is shorter than min_length"),
            Self::Long => out.write_str("is longer than max_length"),
            Self::Below => out.write_str("is below min"),
            Self::Above => out.write_str("is above max"),
            Self::Unordered => out.write_str("cannot be compared with min and max"),
            Self::Disallowed => out.write_str("is not one of the allowed values"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SpecError<'a> {
    NotMapping,
    UnknownKey(&'a str),
    Type,
    LengthBound(&'static str),
    NumericBound(&'static str, Kind),
    Allowed,
    AllowedKind(Kind),
    LengthKind,
    NumericKind,
    LengthOrder,
    NumericOrder,
    RequiredType,
    RequiredDefault,
    Default(Fault),
}

impl Display for SpecError<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMapping => out.write_str("input must be a mapping"),
            Self::UnknownKey(key) => write!(out, "unknown input key {key:.64}"),
            Self::Type => out.write_str(
                "type must be string, integer, number, boolean, list or object",
            ),
            Self::LengthBound(key) => {
                write!(out, "{key} must be an integer from 0 to {MAX_LENGTH_BOUND}")
            }
            Self::NumericBound(key, kind) => write!(out, "{key} must be a {}", kind.name()),
            Self::Allowed => write!(out, "allowed must be a list of 1 to {MAX_ALLOWED} values"),
            Self::AllowedKind(kind) => {
                write!(out, "allowed values must be of type {}", kind.name())
            }
            Self::LengthKind => {
                out.write_str("min_length and max_length apply to string, list and object")
            }
            Self::NumericKind => out.write_str("min and max apply to integer and number"),
            Self::LengthOrder => out.write_str("min_length exceeds max_length"),
            Self::NumericOrder => out.write_str("min exceeds max"),
            Self::RequiredType => out.write_str("required must be a boolean"),
            Self::RequiredDefault => out.write_str("a required input cannot have a default"),
            Self::Default(fault) => write!(out, "default {fault}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InputError<'a> {
    Declarations,
    NotObject,
    Unknown(&'a str),
    Missing(&'a str),
    Invalid(&'a str, Fault),
    ParamsClash(&'a str),
}

impl Display for InputError<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declarations => out.write_str("invalid input declarations"),
            Self::NotObject => out.write_str("inputs must be an object"),
            Self::Unknown(name) => write!(out, "unknown input {name:.64}"),
            Self::Missing(name) => write!(out, "missing input {name:.64}"),
            Self::Invalid(name, fault) => write!(out, "input {name:.64} {fault}"),
            Self::ParamsClash(name) => {
                write!(out, "input {name:.64} conflicts with a caller params key")
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DeclareError {
    Reserved,
    NotMapping,
    TooMany,
    BadName,
    ParamsClash,
}

impl Display for DeclareError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reserved => write!(out, "params key {KEY} is reserved"),
            Self::NotMapping => out.write_str("inputs must be a mapping"),
            Self::TooMany => write!(out, "at most {MAX_INPUTS} inputs"),
            Self::BadName => out.write_str("input names are identifiers of at most 64 bytes"),
            Self::ParamsClash => out.write_str("input name collides with a params key"),
        }
    }
}

struct Spec<'a> {
    kind: Kind,
    required: bool,
    default: Option<&'a Value>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    min: Option<&'a Number>,
    max: Option<&'a Number>,
    allowed: &'a [Value],
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let head = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    head && name.len() <= MAX_NAME_BYTES && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn length_bound<'a>(
    fields: &'a Map<String, Value>,
    key: &'static str,
) -> Result<Option<usize>, SpecError<'a>> {
    let Some(value) = fields.get(key) else {
        return Ok(None);
    };
    match value.as_u64().map(usize::try_from) {
        Some(Ok(bound)) if bound <= MAX_LENGTH_BOUND => Ok(Some(bound)),
        _ => Err(SpecError::LengthBound(key)),
    }
}

fn numeric_bound<'a>(
    fields: &'a Map<String, Value>,
    key: &'static str,
    kind: Kind,
) -> Result<Option<&'a Number>, SpecError<'a>> {
    let Some(value) = fields.get(key) else {
        return Ok(None);
    };
    match value.as_number() {
        Some(bound) if kind != Kind::Integer || is_integer(bound) => Ok(Some(bound)),
        _ => Err(SpecError::NumericBound(key, kind)),
    }
}

fn parse_kind(fields: &Map<String, Value>) -> Result<Kind, SpecError<'_>> {
    let text = fields.get("type").and_then(Value::as_str);
    text.and_then(Kind::parse).ok_or(SpecError::Type)
}

fn parse_allowed(fields: &Map<String, Value>, kind: Kind) -> Result<&[Value], SpecError<'_>> {
    let Some(value) = fields.get("allowed") else {
        return Ok(&[]);
    };
    let list = value
        .as_array()
        .filter(|list| !list.is_empty() && list.len() <= MAX_ALLOWED);
    let Some(list) = list else {
        return Err(SpecError::Allowed);
    };
    if !list.iter().all(|item| kind.admits(item)) {
        return Err(SpecError::AllowedKind(kind));
    }
    Ok(list)
}

fn parse_spec(value: &Value) -> Result<Spec<'_>, SpecError<'_>> {
    let Some(fields) = value.as_object() else {
        return Err(SpecError::NotMapping);
    };
    if let Some(key) = fields.keys().find(|k| !SPEC_KEYS.contains(&k.as_str())) {
        return Err(SpecError::UnknownKey(key));
    }
    let kind = parse_kind(fields)?;
    let spec = Spec {
        kind,
        required: true,
        default: fields.get("default"),
        min_length: length_bound(fields, "min_length")?,
        max_length: length_bound(fields, "max_length")?,
        min: numeric_bound(fields, "min", kind)?,
        max: numeric_bound(fields, "max", kind)?,
        allowed: parse_allowed(fields, kind)?,
    };
    finish_spec(fields, spec)
}

fn finish_spec<'a>(
    fields: &'a Map<String, Value>,
    mut spec: Spec<'a>,
) -> Result<Spec<'a>, SpecError<'a>> {
    let kind = spec.kind;
    if (spec.min_length.is_some() || spec.max_length.is_some()) && !kind.sized() {
        return Err(SpecError::LengthKind);
    }
    if (spec.min.is_some() || spec.max.is_some()) && !kind.numeric() {
        return Err(SpecError::NumericKind);
    }
    if let (Some(low), Some(high)) = (spec.min_length, spec.max_length)
        && low > high
    {
        return Err(SpecError::LengthOrder);
    }
    if let (Some(low), Some(high)) = (spec.min, spec.max)
        && compare(low, high) == Some(Ordering::Greater)
    {
        return Err(SpecError::NumericOrder);
    }
    spec.required = match fields.get("required") {
        None => spec.default.is_none(),
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(SpecError::RequiredType),
    };
    if spec.required && spec.default.is_some() {
        return Err(SpecError::RequiredDefault);
    }
    if let Some(default) = spec.default {
        check_value(&spec, default).map_err(SpecError::Default)?;
    }
    Ok(spec)
}

fn compare(left: &Number, right: &Number) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (left.as_i64(), right.as_i64()) {
        return Some(a.cmp(&b));
    }
    if let (Some(a), Some(b)) = (left.as_u64(), right.as_u64()) {
        return Some(a.cmp(&b));
    }
    let (a, b) = (left.as_f64()?, right.as_f64()?);
    a.partial_cmp(&b)
}

fn size_of(value: &Value) -> usize {
    match value {
        Value::String(text) => text.chars().count(),
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.len(),
        _ => 0,
    }
}

fn check_range(spec: &Spec<'_>, number: &Number) -> Result<(), Fault> {
    if let Some(low) = spec.min {
        match compare(number, low) {
            Some(Ordering::Less) => return Err(Fault::Below),
            Some(_) => {}
            None => return Err(Fault::Unordered),
        }
    }
    if let Some(high) = spec.max {
        match compare(number, high) {
            Some(Ordering::Greater) => return Err(Fault::Above),
            Some(_) => {}
            None => return Err(Fault::Unordered),
        }
    }
    Ok(())
}

fn check_value(spec: &Spec<'_>, value: &Value) -> Result<(), Fault> {
    if !spec.kind.admits(value) {
        return Err(Fault::Kind(spec.kind));
    }
    let size = size_of(value);
    if spec.min_length.is_some_and(|low| size < low) {
        return Err(Fault::Short);
    }
    if spec.max_length.is_some_and(|high| size > high) {
        return Err(Fault::Long);
    }
    if let Some(number) = value.as_number() {
        check_range(spec, number)?;
    }
    if !spec.allowed.is_empty() && !spec.allowed.contains(value) {
        return Err(Fault::Disallowed);
    }
    Ok(())
}

fn input_path(name: &str) -> String {
    render(&format_args!("/inputs/{}", pointer(name)))
}

fn check_entry(
    params: &Map<String, Value>,
    name: &str,
    spec: &Value,
) -> Result<(), Result<DeclareError, String>> {
    if !valid_name(name) {
        return Err(Ok(DeclareError::BadName));
    }
    if params.contains_key(name) {
        return Err(Ok(DeclareError::ParamsClash));
    }
    parse_spec(spec).map(drop).map_err(|reason| Err(render(&reason)))
}

pub(super) fn declare(
    at: &Source,
    root: &mut Map<String, Value>,
    params: &mut Map<String, Value>,
) -> Result<(), Error> {
    if params.contains_key(KEY) {
        return Err(at.error("/params", render(&DeclareError::Reserved)));
    }
    let Some(value) = root.remove("inputs") else {
        return Ok(());
    };
    let Some(fields) = value.as_object() else {
        return Err(at.error("/inputs", render(&DeclareError::NotMapping)));
    };
    if fields.len() > MAX_INPUTS {
        return Err(at.error("/inputs", render(&DeclareError::TooMany)));
    }
    for (name, spec) in fields {
        check_entry(params, name, spec).map_err(|reason| {
            let message = reason.map_or_else(|text| text, |fault| render(&fault));
            at.error(&input_path(name), message)
        })?;
    }
    if !fields.is_empty() {
        params.insert(KEY.into(), value);
    }
    Ok(())
}

fn parse_all(declared: &Value) -> Result<Vec<(&str, Spec<'_>)>, String> {
    let Some(fields) = declared.as_object() else {
        return Err(render(&InputError::Declarations));
    };
    fields
        .iter()
        .map(|(name, value)| {
            let spec = parse_spec(value).map_err(|reason| render(&reason))?;
            Ok((name.as_str(), spec))
        })
        .collect()
}

fn bind(specs: &[(&str, Spec<'_>)], given: &mut Map<String, Value>) -> Result<Map<String, Value>, String> {
    let unknown = given
        .keys()
        .find(|key| !specs.iter().any(|(name, _)| name == key));
    if let Some(name) = unknown {
        return Err(render(&InputError::Unknown(name)));
    }
    let mut bound = Map::new();
    for (name, spec) in specs {
        match (given.remove(*name), spec.default) {
            (Some(value), _) => {
                check_value(spec, &value)
                    .map_err(|fault| render(&InputError::Invalid(name, fault)))?;
                bound.insert((*name).into(), value);
            }
            (None, Some(default)) => {
                bound.insert((*name).into(), Value::deserialize(default).map_err(|_| render(&InputError::Declarations))?);
            }
            (None, None) if spec.required => return Err(render(&InputError::Missing(name))),
            (None, None) => {}
        }
    }
    Ok(bound)
}

fn take_supplied(caller: &mut Map<String, Value>) -> Result<Map<String, Value>, String> {
    match caller.remove("inputs") {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(fields)) => Ok(fields),
        Some(_) => Err(render(&InputError::NotObject)),
    }
}

pub fn resolve(graph: &Graph, context: Value) -> Result<Value, String> {
    let Some(declared) = graph.params.get(KEY) else {
        return Ok(graph.merge_context(&context));
    };
    let specs = parse_all(declared)?;
    let mut caller = match context {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    let mut given = take_supplied(&mut caller)?;
    let bound = bind(&specs, &mut given)?;
    let mut params = match caller.remove("params") {
        Some(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    if let Some(name) = bound.keys().find(|name| params.contains_key(*name)) {
        return Err(render(&InputError::ParamsClash(name)));
    }
    params.extend(bound);
    caller.insert("params".into(), Value::Object(params));
    Ok(graph.merge_context(&Value::Object(caller)))
}
