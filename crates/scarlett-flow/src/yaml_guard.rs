use std::collections::BTreeMap;
use std::fmt;

use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use serde_json::{Map, Value};

pub const MAX_SOURCE_BYTES: usize = 1_048_576;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub value: Value,
    pub locations: BTreeMap<String, Location>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl Error {
    fn new(message: impl Into<String>, span: Option<Span>) -> Self {
        let (line, column) = span.map_or((1, 1), |s| (s.start.line(), s.start.col() + 1));
        Self {
            message: message.into(),
            line,
            column,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at line {}, column {}",
            self.message, self.line, self.column
        )
    }
}

impl std::error::Error for Error {}

struct Builder<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    source: &'a str,
    locations: BTreeMap<String, Location>,
    nodes: usize,
    depth: usize,
}

impl<'a> Builder<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), Error> {
        self.parser
            .next_event()
            .ok_or_else(|| Error::new("unexpected end of YAML", None))?
            .map_err(|e| {
                let info = e.info();
                if info.to_ascii_lowercase().contains("anchor") {
                    return Error {
                        message: "anchors and aliases are forbidden".to_owned(),
                        line: e.marker().line(),
                        column: e.marker().col() + 1,
                    };
                }
                Error {
                    message: info.to_owned(),
                    line: e.marker().line(),
                    column: e.marker().col() + 1,
                }
            })
    }

    fn value(&mut self, path: &str) -> Result<Value, Error> {
        let (event, span) = self.next()?;
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Error::new("node limit exceeded", Some(span)));
        }
        match event {
            Event::Scalar(text, style, anchor, tag) => {
                self.reject_features(anchor, tag.as_ref().map(|value| &**value), span)?;
                self.locations.insert(
                    path.to_owned(),
                    Location {
                        line: span.start.line(),
                        column: span.start.col() + 1,
                    },
                );
                scalar_value(&text, style)
                    .ok_or_else(|| Error::new("unsupported scalar", Some(span)))
            }
            Event::SequenceStart(anchor, tag) => {
                self.reject_features(anchor, tag.as_ref().map(|value| &**value), span)?;
                self.locations.insert(
                    path.to_owned(),
                    Location {
                        line: span.start.line(),
                        column: span.start.col() + 1,
                    },
                );
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(Error::new("nesting too deep", Some(span)));
                }
                let mut values = Vec::new();
                loop {
                    let (next, next_span) = self.next()?;
                    if matches!(next, Event::SequenceEnd) {
                        break;
                    }
                    let child = match next {
                        _ => self.unread_value(next, next_span, path, values.len())?,
                    };
                    values.push(child);
                }
                self.depth -= 1;
                Ok(Value::Array(values))
            }
            Event::MappingStart(anchor, tag) => {
                self.reject_features(anchor, tag.as_ref().map(|value| &**value), span)?;
                self.locations.insert(
                    path.to_owned(),
                    Location {
                        line: span.start.line(),
                        column: span.start.col() + 1,
                    },
                );
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(Error::new("nesting too deep", Some(span)));
                }
                let mut object = Map::new();
                loop {
                    let (key_event, key_span) = self.next()?;
                    if matches!(key_event, Event::MappingEnd) {
                        break;
                    }
                    self.count_node(key_span)?;
                    let key = scalar_key(key_event, key_span)?;
                    if object.contains_key(&key) {
                        return Err(Error::new(format!("duplicate key: {key}"), Some(key_span)));
                    }
                    let child_path = format!("{}/{}", path, escape_pointer(&key));
                    let value = self.value(&child_path)?;
                    object.insert(key, value);
                }
                self.depth -= 1;
                Ok(Value::Object(object))
            }
            Event::Alias(_) => Err(Error::new("aliases and anchors are forbidden", Some(span))),
            _ => Err(Error::new("unexpected YAML event", Some(span))),
        }
    }

    fn unread_value(
        &mut self,
        event: Event<'a>,
        span: Span,
        parent: &str,
        index: usize,
    ) -> Result<Value, Error> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Error::new("node limit exceeded", Some(span)));
        }
        match event {
            Event::Scalar(text, style, anchor, tag) => {
                self.reject_features(anchor, tag.as_ref().map(|value| &**value), span)?;
                let path = child_index_path(parent, index);
                self.locations.insert(
                    path,
                    Location {
                        line: span.start.line(),
                        column: span.start.col() + 1,
                    },
                );
                scalar_value(&text, style)
                    .ok_or_else(|| Error::new("unsupported scalar", Some(span)))
            }
            Event::SequenceStart(anchor, tag) => {
                self.reject_features(anchor, tag.as_ref().map(|value| &**value), span)?;
                self.locations.insert(
                    child_index_path(parent, index),
                    Location {
                        line: span.start.line(),
                        column: span.start.col() + 1,
                    },
                );
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(Error::new("nesting too deep", Some(span)));
                }
                let mut out = Vec::new();
                loop {
                    let (e, s) = self.next()?;
                    if matches!(e, Event::SequenceEnd) {
                        break;
                    }
                    out.push(self.unread_value(
                        e,
                        s,
                        &child_index_path(parent, index),
                        out.len(),
                    )?);
                }
                self.depth -= 1;
                Ok(Value::Array(out))
            }
            Event::MappingStart(anchor, tag) => {
                self.reject_features(anchor, tag.as_ref().map(|value| &**value), span)?;
                self.locations.insert(
                    child_index_path(parent, index),
                    Location {
                        line: span.start.line(),
                        column: span.start.col() + 1,
                    },
                );
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(Error::new("nesting too deep", Some(span)));
                }
                let mut out = Map::new();
                loop {
                    let (e, s) = self.next()?;
                    if matches!(e, Event::MappingEnd) {
                        break;
                    }
                    self.count_node(s)?;
                    let k = scalar_key(e, s)?;
                    if out.contains_key(&k) {
                        return Err(Error::new(format!("duplicate key: {k}"), Some(s)));
                    }
                    let p = child_index_path(parent, index);
                    let v = self.value(&format!("{}/{}", p, escape_pointer(&k)))?;
                    out.insert(k, v);
                }
                self.depth -= 1;
                Ok(Value::Object(out))
            }
            Event::Alias(_) => Err(Error::new("aliases and anchors are forbidden", Some(span))),
            _ => Err(Error::new("unexpected YAML event", Some(span))),
        }
    }

    fn count_node(&mut self, span: Span) -> Result<(), Error> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Error::new("node limit exceeded", Some(span)));
        }
        Ok(())
    }

    fn reject_features(
        &self,
        anchor: usize,
        tag: Option<&saphyr_parser::Tag>,
        span: Span,
    ) -> Result<(), Error> {
        if anchor != 0 {
            return Err(self.anchor_error("anchors and aliases are forbidden", span));
        }
        if tag.is_some() {
            return Err(Error::new("custom tags are forbidden", Some(span)));
        }
        Ok(())
    }

    fn anchor_error(&self, _message: &str, span: Span) -> Error {
        self.anchor_error_at_marker(span.start.line() - 1, span.start.col())
    }

    fn anchor_error_at_marker(&self, line: usize, column: usize) -> Error {
        let text = self.source.lines().nth(line).unwrap_or("");
        let marker = text
            .char_indices()
            .enumerate()
            .filter(|(position, (_, ch))| (*ch == '&' || *ch == '*') && *position <= column)
            .map(|(_, (index, _))| index)
            .last()
            .or_else(|| {
                text.char_indices()
                    .find(|(_, ch)| *ch == '&' || *ch == '*')
                    .map(|(index, _)| index)
            })
            .unwrap_or_else(|| {
                text.char_indices()
                    .nth(column)
                    .map_or(text.len(), |(index, _)| index)
            });
        Error {
            message: "anchors and aliases are forbidden".to_owned(),
            line: line + 1,
            column: text[..marker].chars().count() + 1,
        }
    }
}

pub fn parse(input: &str) -> Result<Document, Error> {
    if input.len() > MAX_SOURCE_BYTES {
        return Err(Error::new("source too large", None));
    }
    if input.trim().is_empty() {
        return Err(Error::new("empty YAML document", None));
    }
    let source = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut builder = Builder {
        parser: Parser::new_from_str(source),
        source,
        locations: BTreeMap::new(),
        nodes: 0,
        depth: 0,
    };
    let (start, _) = builder.next()?;
    if !matches!(start, Event::StreamStart) {
        return Err(Error::new("missing stream start", None));
    }
    let (doc, span) = builder.next()?;
    if !matches!(doc, Event::DocumentStart(_)) {
        return Err(Error::new("missing document start", Some(span)));
    }
    let value = builder.value("")?;
    let (end, end_span) = builder.next()?;
    if !matches!(end, Event::DocumentEnd) {
        return Err(Error::new("missing document end", Some(end_span)));
    }
    let (stream_end, stream_span) = builder.next()?;
    if !matches!(stream_end, Event::StreamEnd) {
        return Err(Error::new(
            "multiple documents are forbidden",
            Some(stream_span),
        ));
    }
    Ok(Document {
        value,
        locations: builder.locations,
    })
}

fn scalar_key(event: Event<'_>, span: Span) -> Result<String, Error> {
    match event {
        Event::Scalar(text, style, anchor, tag) if anchor == 0 && tag.is_none() => {
            if matches!(style, ScalarStyle::Plain) && is_integer_literal(&text) {
                return Ok(text.to_string());
            }
            match scalar_value(&text, style) {
                Some(Value::String(s)) => Ok(s),
                Some(v) => Ok(v.to_string()),
                None => Err(Error::new("unsupported mapping key", Some(span))),
            }
        }
        Event::Alias(_) => Err(Error::new("aliases and anchors are forbidden", Some(span))),
        _ => Err(Error::new("mapping keys must be scalars", Some(span))),
    }
}

fn scalar_value(text: &str, style: ScalarStyle) -> Option<Value> {
    if !matches!(style, ScalarStyle::Plain) {
        return Some(Value::String(text.to_owned()));
    }
    match text {
        "" | "~" | "null" | "Null" | "NULL" => Some(Value::Null),
        "true" | "True" | "TRUE" => Some(Value::Bool(true)),
        "false" | "False" | "FALSE" => Some(Value::Bool(false)),
        _ => text
            .parse::<i64>()
            .ok()
            .map(|n| Value::Number(n.into()))
            .or_else(|| text.parse::<u64>().ok().map(|n| Value::Number(n.into())))
            .or_else(|| {
                text.parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Value::Number)
            })
            .or_else(|| Some(Value::String(text.to_owned()))),
    }
}

fn is_integer_literal(text: &str) -> bool {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn child_index_path(parent: &str, index: usize) -> String {
    if parent.is_empty() {
        format!("/{index}")
    } else {
        format!("{parent}/{index}")
    }
}

fn escape_pointer(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}
