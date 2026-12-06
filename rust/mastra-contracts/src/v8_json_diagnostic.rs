//! V8-style diagnostics for JavaScript `JSON.parse` failures.

use crate::utf16_json_error_position::{Utf16JsonErrorPosition, utf16_json_error_position};

#[derive(Clone, Copy)]
enum Fault {
    End,
    Property,
    DoubleQuotedProperty,
    Colon,
    ArraySeparator,
    ObjectSeparator,
    StringEnd,
    Escape,
    UnicodeEscape,
    Control,
    Minus,
    Fraction,
    Exponent,
    LeadingZero,
    Token,
    Trailing,
}

#[derive(Clone, Copy)]
struct Failure {
    byte: usize,
    fault: Fault,
}

#[derive(Clone, Copy)]
enum Frame {
    ObjectKeyOrEnd,
    ObjectKey,
    ObjectColon,
    ObjectValue,
    ObjectAfterValue,
    ArrayValueOrEnd,
    ArrayValue,
    ArrayAfterValue,
}

struct Parser<'a> {
    source: &'a str,
    byte: usize,
    frames: Vec<Frame>,
}

/// Formats a native V8 `JSON.parse` syntax diagnostic, or returns `None` for valid JSON.
pub fn json_parse_error(source: &str) -> Option<String> {
    let parser = Parser {
        source,
        byte: 0,
        frames: Vec::new(),
    };
    parser
        .parse_document()
        .and_then(|failure| format_failure(source, failure))
}

impl Parser<'_> {
    fn parse_document(mut self) -> Option<Failure> {
        self.skip_space();
        if let Err(failure) = self.start_value() {
            return Some(failure);
        }
        while !self.frames.is_empty() {
            let frame = *self.frames.last()?;
            let result = match frame {
                Frame::ObjectKeyOrEnd => self.object_key(true),
                Frame::ObjectKey => self.object_key(false),
                Frame::ObjectColon => self.object_colon(),
                Frame::ObjectValue => self.object_value(),
                Frame::ObjectAfterValue => self.object_after_value(),
                Frame::ArrayValueOrEnd => self.array_value(true),
                Frame::ArrayValue => self.array_value(false),
                Frame::ArrayAfterValue => self.array_after_value(),
            };
            if let Err(failure) = result {
                return Some(failure);
            }
        }
        self.skip_space();
        if self.byte < self.source.len() {
            Some(Failure {
                byte: self.byte,
                fault: Fault::Trailing,
            })
        } else {
            None
        }
    }

    fn object_key(&mut self, may_close: bool) -> Result<(), Failure> {
        self.skip_space();
        if may_close && self.peek() == Some('}') {
            self.advance();
            self.close_frame();
            return Ok(());
        }
        if self.peek() != Some('"') {
            return Err(self.fail(if may_close {
                Fault::Property
            } else {
                Fault::DoubleQuotedProperty
            }));
        }
        self.string()?;
        self.set_frame(Frame::ObjectColon);
        Ok(())
    }

    fn object_colon(&mut self) -> Result<(), Failure> {
        self.skip_space();
        if self.peek() != Some(':') {
            return Err(self.fail(Fault::Colon));
        }
        self.advance();
        self.set_frame(Frame::ObjectValue);
        Ok(())
    }

    fn object_value(&mut self) -> Result<(), Failure> {
        self.set_frame(Frame::ObjectAfterValue);
        self.start_value()
    }

    fn object_after_value(&mut self) -> Result<(), Failure> {
        self.skip_space();
        match self.peek() {
            Some('}') => {
                self.advance();
                self.close_frame();
                Ok(())
            }
            Some(',') => {
                self.advance();
                self.set_frame(Frame::ObjectKey);
                Ok(())
            }
            _ => Err(self.fail(Fault::ObjectSeparator)),
        }
    }

    fn array_value(&mut self, may_close: bool) -> Result<(), Failure> {
        self.skip_space();
        if may_close && self.peek() == Some(']') {
            self.advance();
            self.close_frame();
            return Ok(());
        }
        self.set_frame(Frame::ArrayAfterValue);
        self.start_value()
    }

    fn array_after_value(&mut self) -> Result<(), Failure> {
        self.skip_space();
        match self.peek() {
            Some(']') => {
                self.advance();
                self.close_frame();
                Ok(())
            }
            Some(',') => {
                self.advance();
                self.set_frame(Frame::ArrayValue);
                Ok(())
            }
            _ => Err(self.fail(Fault::ArraySeparator)),
        }
    }

    fn start_value(&mut self) -> Result<(), Failure> {
        self.skip_space();
        match self.peek() {
            None => Err(self.fail(Fault::End)),
            Some('{') => {
                self.advance();
                self.frames.push(Frame::ObjectKeyOrEnd);
                Ok(())
            }
            Some('[') => {
                self.advance();
                self.frames.push(Frame::ArrayValueOrEnd);
                Ok(())
            }
            Some('"') => self.string(),
            Some('t') => self.keyword("true"),
            Some('f') => self.keyword("false"),
            Some('n') => self.keyword("null"),
            Some('-' | '0'..='9') => self.number(),
            Some(_) => Err(self.fail(Fault::Token)),
        }
    }

    fn string(&mut self) -> Result<(), Failure> {
        self.advance();
        loop {
            match self.peek() {
                None => return Err(self.fail(Fault::StringEnd)),
                Some('"') => {
                    self.advance();
                    return Ok(());
                }
                Some('\u{0}'..='\u{1f}') => return Err(self.fail(Fault::Control)),
                Some('\\') => {
                    self.advance();
                    match self.peek() {
                        Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => self.advance(),
                        Some('u') => {
                            self.advance();
                            let mut scanned = 0;
                            while scanned < 4 {
                                match self.peek() {
                                    Some(character) if character.is_ascii_hexdigit() => {
                                        self.advance();
                                        scanned += 1;
                                    }
                                    _ => return Err(self.fail(Fault::UnicodeEscape)),
                                }
                            }
                        }
                        _ => return Err(self.fail(Fault::Escape)),
                    }
                }
                Some(_) => self.advance(),
            }
        }
    }

    fn number(&mut self) -> Result<(), Failure> {
        if self.peek() == Some('-') {
            self.advance();
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(self.fail(Fault::Minus));
            }
        }
        if self.peek() == Some('0') {
            self.advance();
            if matches!(self.peek(), Some('0'..='9')) {
                return Err(self.fail(Fault::LeadingZero));
            }
        } else {
            self.digits();
        }
        if self.peek() == Some('.') {
            self.advance();
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(self.fail(Fault::Fraction));
            }
            self.digits();
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.advance();
            if matches!(self.peek(), Some('+' | '-')) {
                self.advance();
            }
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(self.fail(Fault::Exponent));
            }
            self.digits();
        }
        Ok(())
    }

    fn keyword(&mut self, keyword: &str) -> Result<(), Failure> {
        let suffix = match self.source.get(self.byte..) {
            Some(value) => value,
            None => return Err(self.fail(Fault::Token)),
        };
        let matched = suffix
            .char_indices()
            .zip(keyword.chars())
            .take_while(|((_, a), b)| a == b)
            .count();
        self.byte += suffix
            .char_indices()
            .nth(matched)
            .map_or(suffix.len(), |(offset, _)| offset);
        if matched == keyword.chars().count() {
            Ok(())
        } else if self.byte == self.source.len() {
            Err(self.fail(Fault::End))
        } else {
            Err(self.fail(Fault::Token))
        }
    }

    fn digits(&mut self) {
        while matches!(self.peek(), Some('0'..='9')) {
            self.advance();
        }
    }
    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.advance();
        }
    }
    fn peek(&self) -> Option<char> {
        self.source.get(self.byte..)?.chars().next()
    }
    fn advance(&mut self) {
        self.byte += self.peek().map_or(0, char::len_utf8);
    }
    fn fail(&self, fault: Fault) -> Failure {
        Failure {
            byte: self.byte,
            fault,
        }
    }
    fn set_frame(&mut self, frame: Frame) {
        if let Some(slot) = self.frames.last_mut() {
            *slot = frame;
        }
    }
    fn close_frame(&mut self) {
        let _removed = self.frames.pop();
    }
}

fn format_failure(source: &str, failure: Failure) -> Option<String> {
    let Utf16JsonErrorPosition {
        position,
        line,
        column,
    } = utf16_json_error_position(source, failure.byte)?;
    let at = format!(" at position {position} (line {line} column {column})");
    Some(match failure.fault {
        Fault::End => "Unexpected end of JSON input".to_owned(),
        Fault::Property => format!("Expected property name or '}}' in JSON{at}"),
        Fault::DoubleQuotedProperty => format!("Expected double-quoted property name in JSON{at}"),
        Fault::Colon => format!("Expected ':' after property name in JSON{at}"),
        Fault::ArraySeparator => format!("Expected ',' or ']' after array element in JSON{at}"),
        Fault::ObjectSeparator => format!("Expected ',' or '}}' after property value in JSON{at}"),
        Fault::StringEnd => format!("Unterminated string in JSON{at}"),
        Fault::Escape => format!("Bad escaped character in JSON{at}"),
        Fault::UnicodeEscape => format!("Bad Unicode escape in JSON{at}"),
        Fault::Control => format!("Bad control character in string literal in JSON{at}"),
        Fault::Minus => format!("No number after minus sign in JSON{at}"),
        Fault::Fraction => format!("Unterminated fractional number in JSON{at}"),
        Fault::Exponent => format!("Exponent part is missing a number in JSON{at}"),
        Fault::LeadingZero => format!("Unexpected number in JSON{at}"),
        Fault::Token => unexpected_token(source, failure.byte),
        Fault::Trailing => format!("Unexpected non-whitespace character after JSON{at}"),
    })
}

fn unexpected_token(source: &str, byte: usize) -> String {
    if matches!(source, "undefined" | "NaN" | "Infinity" | "[object Object]") {
        return format!("\"{source}\" is not valid JSON");
    }
    let Some(token) = source.get(byte..).and_then(|tail| tail.chars().next()) else {
        return "Unexpected end of JSON input".to_owned();
    };
    let position = source
        .get(..byte)
        .map_or(0, |prefix| prefix.encode_utf16().count());
    let length = source.encode_utf16().count();
    const CONTEXT: usize = 10;
    if length <= CONTEXT * 2 {
        return format!("Unexpected token '{token}', \"{source}\" is not valid JSON");
    }
    let start = position.saturating_sub(CONTEXT);
    let end = (position + CONTEXT).min(length);
    let fragment = String::from_utf16_lossy(
        &source
            .encode_utf16()
            .skip(start)
            .take(end - start)
            .collect::<Vec<_>>(),
    );
    let before = if start == 0 { "" } else { "..." };
    let after = if end == length { "" } else { "..." };
    format!("Unexpected token '{token}', {before}\"{fragment}\"{after} is not valid JSON")
}

#[cfg(test)]
mod tests {
    use super::json_parse_error;

    #[test]
    fn classifies_native_grammar_errors_with_utf16_positions() {
        [
            ("", "Unexpected end of JSON input"),
            (
                "{",
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
            ),
            (
                "{\"a\"}",
                "Expected ':' after property name in JSON at position 4 (line 1 column 5)",
            ),
            (
                "{\"a\":1,}",
                "Expected double-quoted property name in JSON at position 7 (line 1 column 8)",
            ),
            (
                "[1 2]",
                "Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)",
            ),
            (
                "\"x\n\"",
                "Bad control character in string literal in JSON at position 2 (line 1 column 3)",
            ),
            (
                "\"😀\\x\"",
                "Bad escaped character in JSON at position 4 (line 1 column 5)",
            ),
            (
                "\"\\u12\"",
                "Bad Unicode escape in JSON at position 5 (line 1 column 6)",
            ),
            (
                "1.",
                "Unterminated fractional number in JSON at position 2 (line 1 column 3)",
            ),
            (
                "1e",
                "Exponent part is missing a number in JSON at position 2 (line 1 column 3)",
            ),
            ("tru", "Unexpected end of JSON input"),
            ("undefined", "\"undefined\" is not valid JSON"),
            ("x", "Unexpected token 'x', \"x\" is not valid JSON"),
            ("[object Object]", "\"[object Object]\" is not valid JSON"),
            (
                "[123456789,123456789,x]",
                "Unexpected token 'x', ...\"123456789,x]\" is not valid JSON",
            ),
            (
                "[                  x,42,            ]",
                "Unexpected token 'x', ...\"          x,42,     \"... is not valid JSON",
            ),
            (
                " {\rx}",
                "Expected property name or '}' in JSON at position 3 (line 2 column 1)",
            ),
            (
                " {\r\nx}",
                "Expected property name or '}' in JSON at position 4 (line 2 column 1)",
            ),
        ]
        .into_iter()
        .for_each(|(source, expected)| {
            assert_eq!(json_parse_error(source).as_deref(), Some(expected))
        });
    }

    #[test]
    fn accepts_json_and_formats_trailing_tokens() {
        ["null", "true", "[1, {\"x\": -2.5e+4}]", "\"\\uD800\""]
            .into_iter()
            .for_each(|source| assert_eq!(json_parse_error(source), None));
        assert_eq!(
            json_parse_error("truex").as_deref(),
            Some("Unexpected non-whitespace character after JSON at position 4 (line 1 column 5)")
        );
    }

    #[test]
    fn handles_nesting_well_beyond_native_recursion_depth() {
        let depth = 1_024;
        let valid = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(json_parse_error(&valid), None);

        let invalid = format!("{}0", "[".repeat(depth));
        let expected = format!(
            "Expected ',' or ']' after array element in JSON at position {} (line 1 column {})",
            depth + 1,
            depth + 2
        );
        assert_eq!(
            json_parse_error(&invalid).as_deref(),
            Some(expected.as_str())
        );
    }
}
