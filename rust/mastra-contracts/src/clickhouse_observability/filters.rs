use std::{fmt, ops::Bound, slice};

use serde_json::{Map, Value};

use super::Identifier;
use crate::{js_whitespace, vector_filter::ObjectFields};

const COMMON: [&str; 22] = [
    "traceId",
    "spanId",
    "entityType",
    "entityName",
    "entityVersionId",
    "parentEntityVersionId",
    "parentEntityType",
    "parentEntityName",
    "rootEntityVersionId",
    "rootEntityType",
    "rootEntityName",
    "userId",
    "organizationId",
    "experimentId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "serviceName",
    "environment",
    "executionSource",
];
const TRACE: [&str; 22] = [
    "spanType",
    "entityType",
    "entityId",
    "entityName",
    "entityVersionId",
    "parentEntityVersionId",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "rootEntityVersionId",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "experimentId",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "environment",
];

/// Whole milliseconds since the Unix epoch, within the original Date domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EpochMillis(i64);

impl EpochMillis {
    pub fn new(value: i64) -> Option<Self> {
        (value.unsigned_abs() <= 8_640_000_000_000_000).then_some(Self(value))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TimeRange {
    pub start: Bound<EpochMillis>,
    pub end: Bound<EpochMillis>,
}

impl Default for TimeRange {
    fn default() -> Self {
        Self {
            start: Bound::Unbounded,
            end: Bound::Unbounded,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TraceTime {
    pub started_at: TimeRange,
    pub ended_at: TimeRange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Signal {
    Logs,
    Metrics,
    Scores,
    Feedback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeprecatedSource(pub Signal);

impl fmt::Display for DeprecatedSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (signal, replacement) = match self.0 {
            Signal::Logs => ("logs", "executionSource"),
            Signal::Metrics => ("metrics", "executionSource"),
            Signal::Scores => ("scores", "scoreSource or executionSource"),
            Signal::Feedback => ("feedback", "feedbackSource or executionSource"),
        };
        write!(
            f,
            "Deprecated `source` filter is not supported for {signal}; use `{replacement}` instead."
        )
    }
}

impl std::error::Error for DeprecatedSource {}

/// SQL predicates and named binds, in the order the original produced them.
#[derive(Debug, Default, PartialEq)]
pub struct FilterResult {
    pub conditions: Vec<String>,
    pub params: Map<String, Value>,
}

struct Column<'a>(Option<Identifier<'a>>, &'static str);

impl fmt::Display for Column<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(Identifier(alias)) = self.0 {
            write!(f, "{alias}.")?;
        }
        f.write_str(self.1)
    }
}

struct Builder<'a> {
    alias: Option<Identifier<'a>>,
    result: FilterResult,
}

impl<'a> Builder<'a> {
    fn new(alias: Option<Identifier<'a>>) -> Self {
        Self {
            alias,
            result: FilterResult::default(),
        }
    }

    fn push(&mut self, condition: String, param: impl Into<String>, value: impl Into<Value>) {
        self.result.conditions.push(condition);
        self.result.params.insert(param.into(), value.into());
    }

    fn eq(&mut self, field: &'static str, param: &'static str, value: Option<&Value>) {
        if let Some(value) = value.filter(|value| !value.is_null()) {
            let col = Column(self.alias, field);
            self.push(format!("{col} = {{{param}:String}}"), param, value.clone());
        }
    }

    fn equal_fields(&mut self, fields: &Map<String, Value>, columns: &[&'static str]) {
        for &field in columns {
            self.eq(field, field, fields.get(field));
        }
    }

    fn in_list(&mut self, field: &'static str, param: &'static str, value: Option<&Value>) {
        if let Some(items) = value
            .and_then(Value::as_array)
            .filter(|items| !items.is_empty())
        {
            let col = Column(self.alias, field);
            self.push(
                format!("{col} IN {{{param}:Array(String)}}"),
                param,
                Value::Array(items.clone()),
            );
        }
    }

    fn one_or_many(
        &mut self,
        field: &'static str,
        list_param: &'static str,
        value: Option<&Value>,
    ) {
        if value.is_some_and(Value::is_string) {
            self.eq(field, field, value);
        } else {
            self.in_list(field, list_param, value);
        }
    }

    fn time(&mut self, field: &'static str, range: TimeRange) {
        let col = Column(self.alias, field);
        for (bound, suffix, included, excluded) in [
            (range.start, "Start", ">=", ">"),
            (range.end, "End", "<=", "<"),
        ] {
            let (EpochMillis(ms), op) = match bound {
                Bound::Included(date) => (date, included),
                Bound::Excluded(date) => (date, excluded),
                Bound::Unbounded => continue,
            };
            let param = format!("{field}{suffix}");
            self.push(format!("{col} {op} {{{param}:DateTime64(3)}}"), param, ms);
        }
    }

    fn tags(&mut self, values: Option<&Value>) {
        let col = Column(self.alias, "tags");
        for (index, value) in values
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            if let Some(tag) = value
                .as_str()
                .filter(|tag| !tag.trim_matches(js_whitespace).is_empty())
            {
                let param = format!("tag_{index}");
                self.push(format!("has({col}, {{{param}:String}})"), param, tag);
            }
        }
    }

    fn string_map(&mut self, field: &'static str, values: Option<&Value>, key: &str, value: &str) {
        let Some(values) = values.and_then(Value::as_object) else {
            return;
        };
        let col = Column(self.alias, field);
        for (index, (name, text)) in ObjectFields::new(values)
            .filter_map(|(name, value)| value.as_str().map(|text| (name, text)))
            .enumerate()
        {
            let key_param = format!("{key}_{index}");
            let val_param = format!("{value}_{index}");
            self.result.conditions.push(format!(
                "{col}[{{{key_param}:String}}] = {{{val_param}:String}}"
            ));
            self.result.params.insert(key_param, name.into());
            self.result.params.insert(val_param, text.into());
        }
    }
}

/// Build trace-root predicates from decoded filter fields and separately typed date boundaries.
pub fn trace_filters(
    fields: &Map<String, Value>,
    time: TraceTime,
    alias: Option<Identifier<'_>>,
) -> FilterResult {
    let mut out = Builder::new(alias);
    out.time("startedAt", time.started_at);
    out.time("endedAt", time.ended_at);
    out.equal_fields(fields, &TRACE);
    out.eq("executionSource", "source", fields.get("source"));
    out.eq("serviceName", "serviceName", fields.get("serviceName"));
    out.tags(fields.get("tags"));
    out.string_map("metadataSearch", fields.get("metadata"), "meta_k", "meta_v");
    let column = Column(alias, "error");
    let status = match fields.get("status").and_then(Value::as_str) {
        Some("error") => Some(format!("{column} IS NOT NULL")),
        Some("success") => Some(format!("{column} IS NULL")),
        Some("running") => Some("1 = 0".to_owned()),
        _ => None,
    };
    out.result.conditions.extend(status);
    out.result
}

/// Compile one signal's predicates without doing any database I/O.
pub fn signal_filters(
    signal: Signal,
    fields: &Map<String, Value>,
    timestamp: TimeRange,
    alias: Option<Identifier<'_>>,
) -> Result<FilterResult, DeprecatedSource> {
    if fields.contains_key("source") {
        return Err(DeprecatedSource(signal));
    }
    let mut out = Builder::new(alias);
    out.time("timestamp", timestamp);
    out.equal_fields(fields, &COMMON);
    out.tags(fields.get("tags"));
    match signal {
        Signal::Logs => out.one_or_many("level", "levels", fields.get("level")),
        Signal::Metrics => {
            out.in_list("traceId", "traceIds", fields.get("traceIds"));
            out.in_list("experimentId", "experimentIds", fields.get("experimentIds"));
            out.in_list("name", "metricNames", fields.get("name"));
            out.equal_fields(fields, &["provider", "model", "costUnit"]);
            out.string_map("labels", fields.get("labels"), "label_k", "label_v");
        }
        Signal::Scores => {
            out.eq("scoreSource", "scoreSource", fields.get("scoreSource"));
            out.one_or_many("scorerId", "scorerIds", fields.get("scorerId"));
            if let Some(metadata) = fields.get("metadata").and_then(Value::as_object) {
                score_metadata(&mut out.result, Column(alias, "metadata"), metadata);
            }
        }
        Signal::Feedback => {
            let actor = fields
                .get("feedbackUserId")
                .filter(|value| !value.is_null())
                .or_else(|| fields.get("userId"));
            out.eq("feedbackUserId", "feedbackUserId", actor);
            out.equal_fields(fields, &["feedbackSource", "reviewStatus"]);
            out.one_or_many("feedbackType", "feedbackTypes", fields.get("feedbackType"));
        }
    }
    Ok(out.result)
}

enum Children<'a> {
    List(std::iter::Enumerate<slice::Iter<'a, Value>>),
    Map(ObjectFields<'a>),
}

impl<'a> Children<'a> {
    fn next(&mut self, out: &mut FilterResult, next: &mut usize) -> Option<(String, &'a Value)> {
        match self {
            Self::List(items) => items
                .next()
                .map(|(index, value)| ((index + 1).to_string(), value)),
            Self::Map(entries) => entries.next().map(|(key, value)| {
                let param = format!("score_meta_v_k_{next}");
                *next += 1;
                let part = format!("{{{param}:String}}");
                out.params.insert(param, key.into());
                (part, value)
            }),
        }
    }
}

fn score_value<'a>(
    out: &mut FilterResult,
    src: &str,
    path: &str,
    value: &'a Value,
    next: &mut usize,
) -> Option<Children<'a>> {
    let (check, extract, ty, value) = match value {
        Value::Null => {
            out.conditions.push(format!(
                "JSONHas({src}, {path}) AND JSONType({src}, {path}) = 'Null'"
            ));
            return None;
        }
        Value::String(text) => (
            "= 'String'",
            "JSONExtractString",
            "String",
            text.as_str().into(),
        ),
        Value::Number(num) => (
            "IN ('Int64', 'UInt64', 'Double')",
            "JSONExtractFloat",
            "Float64",
            Value::Number(num.clone()),
        ),
        Value::Bool(flag) => (
            "= 'Bool'",
            "JSONExtractBool",
            "UInt8",
            u8::from(*flag).into(),
        ),
        Value::Array(values) => {
            out.conditions.push(format!(
                "JSONType({src}, {path}) = 'Array' AND JSONLength({src}, {path}) = {}",
                values.len()
            ));
            return Some(Children::List(values.iter().enumerate()));
        }
        Value::Object(values) => {
            out.conditions.push(format!(
                "JSONType({src}, {path}) = 'Object' AND JSONLength({src}, {path}) = {}",
                values.len()
            ));
            return Some(Children::Map(ObjectFields::new(values)));
        }
    };
    let param = format!("score_meta_v_{next}");
    *next += 1;
    out.conditions.push(format!(
        "JSONType({src}, {path}) {check} AND {extract}({src}, {path}) = {{{param}:{ty}}}"
    ));
    out.params.insert(param, value);
    None
}

fn score_metadata(out: &mut FilterResult, column: Column<'_>, fields: &Map<String, Value>) {
    if fields.is_empty() {
        return;
    }
    let src = format!("ifNull({column}, '{{}}')");
    let mut path = String::new();
    let mut stack = Vec::new();
    let mut next = 0;
    // Each input node is visited once. Only its active ancestor frames stay on the stack.
    for (index, (key, value)) in ObjectFields::new(fields).enumerate() {
        let param = format!("score_meta_k_{index}");
        path.clear();
        path.push_str(&format!("{{{param}:String}}"));
        out.params.insert(param, key.into());
        if let Some(children) = score_value(out, &src, &path, value, &mut next) {
            stack.push((path.len(), children));
        }
        while let Some((length, children)) = stack.last_mut() {
            let Some((part, value)) = children.next(out, &mut next) else {
                stack.pop();
                continue;
            };
            path.truncate(*length);
            path.push_str(", ");
            path.push_str(&part);
            if let Some(children) = score_value(out, &src, &path, value, &mut next) {
                stack.push((path.len(), children));
            }
        }
    }
}
