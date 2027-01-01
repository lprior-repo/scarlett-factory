use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use serde_json::{Map, Value};

pub const MAX_SOURCE_BYTES: usize = 1_048_576;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 100_000;
const MAX_EVENTS: usize = 100_016;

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
        let (line, column) = match span {
            Some(span_value) => (span_value.start.line(), plus_one(span_value.start.col())),
            None => (1, 1),
        };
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

fn plus_one(value: usize) -> usize {
    value.saturating_add(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Sequence,
    Mapping,
}

struct Frame {
    kind: FrameKind,
    path: String,
    sequence: Vec<Value>,
    mapping: Map<String, Value>,
    pending_key: Option<String>,
    expecting_key: bool,
}

impl Frame {
    fn new(kind: FrameKind, path: String) -> Self {
        Self {
            kind,
            path,
            sequence: Vec::new(),
            mapping: Map::new(),
            pending_key: None,
            expecting_key: matches!(kind, FrameKind::Mapping),
        }
    }
}

struct ScalarInput<'a> {
    text: Cow<'a, str>,
    style: ScalarStyle,
    anchor: usize,
    tag: Option<Cow<'a, saphyr_parser::Tag>>,
    span: Span,
}

struct Builder<'a> {
    source: &'a str,
    previous_end: saphyr_parser::Marker,
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    locations: BTreeMap<String, Location>,
    nodes: usize,
    stack: Vec<Frame>,
    root: Option<Value>,
}

impl<'a> Builder<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), Error> {
        if self.nodes > MAX_NODES {
            return Err(Error::new("node limit exceeded", None));
        }
        if self.stack.len() > MAX_DEPTH {
            return Err(Error::new("nesting too deep", None));
        }
        let result = self
            .parser
            .next_event()
            .ok_or_else(|| Error::new("unexpected end of YAML", None))?;
        match result {
            Ok((event, span)) => Ok((event, span)),
            Err(parse_error) => Err(parse_error_to_error(parse_error)),
        }
    }

    fn count_node(&mut self, span: Span) -> Result<(), Error> {
        let next = self
            .nodes
            .checked_add(1)
            .ok_or_else(|| Error::new("node limit exceeded", Some(span)))?;
        if next > MAX_NODES {
            return Err(Error::new("node limit exceeded", Some(span)));
        }
        self.nodes = next;
        Ok(())
    }

    fn reject_features(&self, anchor: usize, has_tag: bool, span: Span) -> Result<(), Error> {
        if anchor != 0 {
            let anchor_span = self.anchor_span(span);
            return Err(Error::new(
                "anchors and aliases are forbidden",
                Some(anchor_span),
            ));
        }
        if has_tag {
            return Err(Error::new("custom tags are forbidden", Some(span)));
        }
        Ok(())
    }

    fn anchor_span(&self, value_span: Span) -> Span {
        let start = (self.previous_end.line(), self.previous_end.col());
        let end = (value_span.start.line(), value_span.start.col());
        let mut next_line = 1;
        let mut after_cr = false;
        for text in self.source.split_inclusive(['\r', '\n']) {
            if after_cr && text == "\n" {
                after_cr = false;
                continue;
            }
            after_cr = text.ends_with('\r');
            let line = next_line;
            next_line = plus_one(next_line);
            if line < start.0 || line > end.0 {
                continue;
            }
            let mut boundary = true;
            for (column, character) in text.chars().enumerate() {
                if (line, column) < start || (line, column) >= end {
                    continue;
                }
                if boundary && character == '#' {
                    break;
                }
                if boundary && character == '&' {
                    return Span::empty(saphyr_parser::Marker::new(0, line, column));
                }
                boundary = character.is_whitespace()
                    || (boundary && matches!(character, ':' | ',' | '[' | '{' | '?' | '-'));
            }
        }
        value_span
    }

    fn insert_location(&mut self, path: String, span: Span) {
        self.locations.insert(
            path,
            Location {
                line: span.start.line(),
                column: plus_one(span.start.col()),
            },
        );
    }

    fn value_path(&self) -> String {
        match self.stack.last() {
            None => String::new(),
            Some(frame) => match frame.kind {
                FrameKind::Sequence => child_index_path(&frame.path, frame.sequence.len()),
                FrameKind::Mapping => match frame.pending_key.as_ref() {
                    Some(key) => format!("{}/{}", frame.path, escape_pointer(key)),
                    None => String::new(),
                },
            },
        }
    }

    fn run(&mut self) -> Result<(), Error> {
        let mut iterations = 0usize;
        while iterations < MAX_EVENTS {
            iterations = plus_one(iterations);
            let (event, span) = self.next()?;
            if self.handle_event(event, span)? {
                return Ok(());
            }
            self.previous_end = span.end;
        }
        Err(Error::new("event limit exceeded", None))
    }

    fn handle_event(&mut self, event: Event<'a>, span: Span) -> Result<bool, Error> {
        match event {
            Event::Scalar(text, style, anchor, tag) => {
                self.handle_scalar(ScalarInput {
                    text,
                    style,
                    anchor,
                    tag,
                    span,
                })?;
            }
            Event::SequenceStart(anchor, tag) => {
                self.start_frame(FrameKind::Sequence, anchor, tag, span)?;
            }
            Event::MappingStart(anchor, tag) => {
                self.start_frame(FrameKind::Mapping, anchor, tag, span)?;
            }
            Event::SequenceEnd => {
                self.handle_sequence_end(span)?;
            }
            Event::MappingEnd => {
                self.handle_mapping_end(span)?;
            }
            Event::DocumentEnd => {
                if !self.stack.is_empty() || self.root.is_none() {
                    return Err(Error::new("incomplete YAML document", Some(span)));
                }
                return Ok(true);
            }
            Event::Alias(_) => {
                return Err(Error::new("aliases and anchors are forbidden", Some(span)));
            }
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentStart(_) => {
                return Err(Error::new("unexpected YAML event", Some(span)));
            }
        }
        Ok(false)
    }

    fn handle_scalar(&mut self, input: ScalarInput<'a>) -> Result<(), Error> {
        let ScalarInput {
            text,
            style,
            anchor,
            tag,
            span,
        } = input;
        self.count_node(span)?;
        self.reject_features(anchor, tag.is_some(), span)?;
        if self.is_mapping_key() {
            let key = scalar_key_from(text, style, span)?;
            if self.stack.last().is_some_and(|frame| frame.mapping.contains_key(&key)) {
                return Err(Error::new(format!("duplicate key: {key}"), Some(span)));
            }
            self.set_pending_key(key)?;
            return Ok(());
        }
        let path = self.value_path();
        self.insert_location(path, span);
        let converted = scalar_value(&text, style)
            .ok_or_else(|| Error::new("unsupported scalar", Some(span)))?;
        self.deliver(converted, span)
    }

    fn is_mapping_key(&self) -> bool {
        match self.stack.last() {
            None => false,
            Some(frame) => matches!(frame.kind, FrameKind::Mapping) && frame.expecting_key,
        }
    }

    fn set_pending_key(&mut self, key: String) -> Result<(), Error> {
        let Some(frame) = self.stack.last_mut() else {
            return Err(Error::new("mapping key has no frame", None));
        };
        if !matches!(frame.kind, FrameKind::Mapping) || !frame.expecting_key {
            return Err(Error::new("unexpected mapping key", None));
        }
        frame.pending_key = Some(key);
        frame.expecting_key = false;
        Ok(())
    }

    fn start_frame(
        &mut self,
        kind: FrameKind,
        anchor: usize,
        tag: Option<Cow<'a, saphyr_parser::Tag>>,
        span: Span,
    ) -> Result<(), Error> {
        self.count_node(span)?;
        self.reject_features(anchor, tag.is_some(), span)?;
        self.check_depth(span)?;
        let path = self.value_path();
        self.insert_location(path.clone(), span);
        self.stack.push(Frame::new(kind, path));
        Ok(())
    }

    fn check_depth(&self, span: Span) -> Result<(), Error> {
        if self.stack.len() >= MAX_DEPTH {
            return Err(Error::new("nesting too deep", Some(span)));
        }
        Ok(())
    }

    fn pop_frame(&mut self, expected: FrameKind, span: Span) -> Result<Frame, Error> {
        let Some(frame) = self.stack.pop() else {
            return Err(Error::new("unexpected collection end", Some(span)));
        };
        if frame.kind != expected {
            return Err(Error::new("mismatched collection end", Some(span)));
        }
        Ok(frame)
    }

    fn handle_sequence_end(&mut self, span: Span) -> Result<(), Error> {
        let frame = self.pop_frame(FrameKind::Sequence, span)?;
        self.deliver(Value::Array(frame.sequence), span)
    }

    fn handle_mapping_end(&mut self, span: Span) -> Result<(), Error> {
        let frame = self.pop_frame(FrameKind::Mapping, span)?;
        if !frame.expecting_key {
            return Err(Error::new("mapping key has no value", Some(span)));
        }
        self.deliver(Value::Object(frame.mapping), span)
    }

    fn deliver(&mut self, value: Value, span: Span) -> Result<(), Error> {
        match self.stack.last_mut() {
            None => {
                if self.root.is_some() {
                    return Err(Error::new("multiple root values", Some(span)));
                }
                self.root = Some(value);
                Ok(())
            }
            Some(frame) => deliver_to_frame(frame, value, span),
        }
    }
}

fn deliver_to_frame(frame: &mut Frame, value: Value, span: Span) -> Result<(), Error> {
    match frame.kind {
        FrameKind::Sequence => {
            if frame.expecting_key {
                return Err(Error::new("unexpected sequence value", Some(span)));
            }
            frame.sequence.push(value);
            Ok(())
        }
        FrameKind::Mapping => {
            if frame.expecting_key {
                return Err(Error::new("mapping key has no value", Some(span)));
            }
            let key = frame
                .pending_key
                .take()
                .ok_or_else(|| Error::new("missing mapping key", Some(span)))?;
            if frame.mapping.contains_key(&key) {
                return Err(Error::new(format!("duplicate key: {key}"), Some(span)));
            }
            frame.mapping.insert(key, value);
            frame.expecting_key = true;
            Ok(())
        }
    }
}

fn parse_error_to_error(parse_error: saphyr_parser::ScanError) -> Error {
    let lowered = parse_error.info().to_ascii_lowercase();
    let message = if lowered.contains("anchor") {
        "anchors and aliases are forbidden".to_owned()
    } else {
        parse_error.info().to_owned()
    };
    Error {
        message,
        line: parse_error.marker().line(),
        column: plus_one(parse_error.marker().col()),
    }
}

pub fn parse(input: &str) -> Result<Document, Error> {
    if input.len() > MAX_SOURCE_BYTES {
        return Err(Error::new("source too large", None));
    }
    if input.trim().is_empty() {
        return Err(Error::new("empty YAML document", None));
    }
    let source = match input.strip_prefix('\u{feff}') {
        Some(stripped) => stripped,
        None => input,
    };
    let mut builder = Builder {
        source,
        previous_end: saphyr_parser::Marker::new(0, 1, 0),
        parser: Parser::new_from_str(source),
        locations: BTreeMap::new(),
        nodes: 0,
        stack: Vec::new(),
        root: None,
    };
    let (start_event, _) = builder.next()?;
    if !matches!(start_event, Event::StreamStart) {
        return Err(Error::new("missing stream start", None));
    }
    let (doc_event, doc_span) = builder.next()?;
    if !matches!(doc_event, Event::DocumentStart(_)) {
        return Err(Error::new("missing document start", Some(doc_span)));
    }
    builder.previous_end = doc_span.start;
    builder.run()?;
    let (stream_event, stream_span) = builder.next()?;
    if !matches!(stream_event, Event::StreamEnd) {
        return Err(Error::new(
            "multiple documents are forbidden",
            Some(stream_span),
        ));
    }
    let root_value = builder.root;
    let finalized = match root_value {
        Some(root_value) => root_value,
        None => Value::Null,
    };
    Ok(Document {
        value: finalized,
        locations: builder.locations,
    })
}

fn scalar_key_from(text: Cow<'_, str>, style: ScalarStyle, span: Span) -> Result<String, Error> {
    if matches!(style, ScalarStyle::Plain) && is_integer_literal(&text) {
        return Ok(text.to_string());
    }
    match scalar_value(&text, style) {
        Some(Value::String(string_value)) => Ok(string_value),
        Some(other_value) => Ok(other_value.to_string()),
        None => Err(Error::new("unsupported mapping key", Some(span))),
    }
}

fn scalar_value(text: &str, style: ScalarStyle) -> Option<Value> {
    match style {
        ScalarStyle::Plain => plain_scalar_value(text),
        ScalarStyle::SingleQuoted => Some(Value::String(text.to_owned())),
        ScalarStyle::DoubleQuoted => Some(Value::String(text.to_owned())),
        ScalarStyle::Literal => Some(Value::String(text.to_owned())),
        ScalarStyle::Folded => Some(Value::String(text.to_owned())),
    }
}

fn plain_scalar_value(text: &str) -> Option<Value> {
    if matches!(text, "" | "~" | "null" | "Null" | "NULL") {
        return Some(Value::Null);
    }
    if matches!(text, "true" | "True" | "TRUE") {
        return Some(Value::Bool(true));
    }
    if matches!(text, "false" | "False" | "FALSE") {
        return Some(Value::Bool(false));
    }
    numeric_or_string_value(text)
}

fn numeric_or_string_value(text: &str) -> Option<Value> {
    if let Ok(integer) = text.parse::<i64>() {
        return Some(Value::Number(integer.into()));
    }
    if let Ok(unsigned) = text.parse::<u64>() {
        return Some(Value::Number(unsigned.into()));
    }
    if let Some(number) = text
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
    {
        return Some(Value::Number(number));
    }
    Some(Value::String(text.to_owned()))
}

fn is_integer_literal(text: &str) -> bool {
    let digits = match text.strip_prefix(['+', '-']) {
        Some(stripped) => stripped,
        None => text,
    };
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
    let first = value.replace('~', "~0");
    first.replace('/', "~1")
}
