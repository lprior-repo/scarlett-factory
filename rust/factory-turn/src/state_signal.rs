//! State signals: tagged XML blocks the turn loop carries as user messages.
//! `StateSignals` is the hook the loop calls: `before_call` before each model call,
//! and `drain` at the points where queued signals may enter the transcript.
//! `NoSignals` is the default that leaves the transcript untouched.

use std::collections::BTreeMap;

use crate::FactoryError;

/// Where the turn loop lets pending signals enter the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainPoint {
    /// Right after a step's tool results are recorded, before the next model call.
    AfterTools,
    /// A plain-text reply that would end the turn; delivering signals forces another call.
    BeforeStop,
}

/// Called right before each model call with the transcript that call will carry.
pub trait StateSignals<T> {
    fn before_call(&self, transcript: &mut T) -> Result<(), FactoryError>;

    /// Delivers the signals pending at `point` into `transcript`. Returns the rendered
    /// text of what was added, or `None` when nothing was pending.
    fn drain(&self, _point: DrainPoint, _transcript: &mut T) -> Result<Option<String>, FactoryError> {
        Ok(None)
    }
}

/// The default hook: no signals are added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoSignals;

impl<T> StateSignals<T> for NoSignals {
    fn before_call(&self, _transcript: &mut T) -> Result<(), FactoryError> {
        Ok(())
    }
}

/// A state signal rendered as `<tag attrs>contents</tag>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateSignal {
    pub tag_name: String,
    /// Attribute values; keys are emitted in sorted order.
    pub attributes: BTreeMap<String, String>,
    pub contents: String,
}

/// Renders a signal the way the original `signalToXmlMarkup` does.
pub fn signal_to_xml(signal: &StateSignal) -> Result<String, FactoryError> {
    assert_xml_name(&signal.tag_name, "tag name")?;
    let mut attributes = String::new();
    for (key, value) in &signal.attributes {
        assert_xml_name(key, "attribute name")?;
        attributes.push(' ');
        attributes.push_str(key);
        attributes.push_str("=\"");
        attributes.push_str(&escape_xml(value).replace('"', "&quot;"));
        attributes.push('"');
    }
    if signal.contents.is_empty() {
        return Ok(format!("<{}{} />", signal.tag_name, attributes));
    }
    let contents = escape_closing_tag(&signal.contents, &signal.tag_name);
    Ok(format!(
        "<{}{}>{}</{}>",
        signal.tag_name, attributes, contents, signal.tag_name
    ))
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn assert_xml_name(name: &str, label: &str) -> Result<(), FactoryError> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if first_ok && rest_ok {
        Ok(())
    } else {
        Err(FactoryError::new(format!(
            "Invalid signal XML {label}: {name}"
        )))
    }
}

/// Escapes every `</tag\s*>` (case-insensitive) inside `contents`, so the body
/// cannot close its own element. `tag` is a validated XML name, so ASCII
/// case-folding is exact.
fn escape_closing_tag(contents: &str, tag: &str) -> String {
    let mut out = String::with_capacity(contents.len());
    let mut last = 0;
    let mut search = 0;
    while let Some(relative) = contents[search..].find("</") {
        let at = search + relative;
        match closing_tag_end(contents, at, tag) {
            Some(end) => {
                out.push_str(&contents[last..at]);
                out.push_str(&escape_xml(&contents[at..end]));
                last = end;
                search = end;
            }
            None => search = at + 2,
        }
    }
    out.push_str(&contents[last..]);
    out
}

/// The end index of a `</tag\s*>` starting at `at` (which holds `</`), if any.
fn closing_tag_end(text: &str, at: usize, tag: &str) -> Option<usize> {
    let after_open = &text[at + 2..];
    let name = after_open.get(..tag.len())?;
    if !name.eq_ignore_ascii_case(tag) {
        return None;
    }
    let after_name = after_open[tag.len()..].trim_start_matches(is_js_whitespace);
    after_name
        .starts_with('>')
        .then(|| text.len() - after_name.len() + 1)
}

/// JavaScript's `\s` class (the regex the original escapes with).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}
