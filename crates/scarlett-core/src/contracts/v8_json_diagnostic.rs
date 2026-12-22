use crate::contracts::utf16_json_error_position::{
    Utf16JsonErrorPosition, utf16_json_error_position, utf16_json_error_position_units,
};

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
    at: usize,
    fault: Fault,
}

struct JsonScan<'a> {
    units: &'a [u16],
    at: usize,
}

type JsonStep = Result<(), Failure>;

const EXPECTED_PROPERTY_OR_BRACE: &str = "Expected property name or '}' in JSON";
const EXPECTED_DOUBLE_QUOTED_PROPERTY: &str = "Expected double-quoted property name in JSON";
const EXPECTED_COLON: &str = "Expected ':' after property name in JSON";
const EXPECTED_COMMA_OR_BRACE: &str = "Expected ',' or '}' after property value in JSON";
const EXPECTED_COMMA_OR_BRACKET: &str = "Expected ',' or ']' after array element in JSON";

/// Returns the V8-style JSON parse diagnostic for UTF-8 text.
pub fn json_parse_error(source: &str) -> Option<String> {
    let text = source.strip_prefix('\u{feff}').unwrap_or(source);
    let units: Vec<u16> = text.encode_utf16().collect();
    json_parse_error_units(&units, Some(text)).map(|message| String::from_utf16_lossy(&message))
}

/// Returns the V8-style JSON parse diagnostic as UTF-16 code units.
/// A leading BOM is ignored, as it is by JSON.parse.
pub fn json_parse_error_utf16(source: &[u16]) -> Option<Vec<u16>> {
    let units = source.strip_prefix(&[0xFEFF]).unwrap_or(source);
    json_parse_error_units(units, None)
}

fn json_parse_error_units(units: &[u16], text: Option<&str>) -> Option<Vec<u16>> {
    let mut parser = JsonScan { units, at: 0 };
    parser
        .document()
        .err()
        .map(|failure| render_failure(units, failure, text))
}

impl JsonScan<'_> {
    fn byte_at(&self, at: usize) -> Option<u8> {
        self.units.get(at).and_then(|&unit| u8::try_from(unit).ok())
    }

    fn byte(&self) -> Option<u8> {
        self.byte_at(self.at)
    }

    fn at_byte(&self, expected: u8) -> bool {
        self.byte() == Some(expected)
    }

    fn at_digit(&self) -> bool {
        matches!(self.byte(), Some(b'0'..=b'9'))
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.byte(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn document(&mut self) -> JsonStep {
        let mut open: Vec<bool> = Vec::new();
        'value: loop {
            self.skip_whitespace();
            match self.byte() {
                Some(b'{') => {
                    self.at += 1;
                    self.skip_whitespace();
                    if self.at_byte(b'}') {
                        self.at += 1;
                    } else {
                        self.key(Fault::Property)?;
                        open.push(true);
                        continue 'value;
                    }
                }
                Some(b'[') => {
                    self.at += 1;
                    self.skip_whitespace();
                    if self.at_byte(b']') {
                        self.at += 1;
                    } else {
                        open.push(false);
                        continue 'value;
                    }
                }
                Some(b'"') => self.string()?,
                Some(b'-' | b'0'..=b'9') => self.number()?,
                Some(b't') => self.literal(b"true")?,
                Some(b'f') => self.literal(b"false")?,
                Some(b'n') => self.literal(b"null")?,
                _ => return Err(self.fail(Fault::Token)),
            }
            loop {
                match open.last() {
                    None => break 'value,
                    Some(false) => {
                        self.skip_whitespace();
                        match self.byte() {
                            Some(b',') => {
                                self.at += 1;
                                continue 'value;
                            }
                            Some(b']') => {
                                self.at += 1;
                                open.pop();
                            }
                            _ => return Err(self.fail(Fault::ArraySeparator)),
                        }
                    }
                    Some(true) => {
                        self.skip_whitespace();
                        match self.byte() {
                            Some(b',') => {
                                self.at += 1;
                                self.skip_whitespace();
                                self.key(Fault::DoubleQuotedProperty)?;
                                continue 'value;
                            }
                            Some(b'}') => {
                                self.at += 1;
                                open.pop();
                            }
                            _ => return Err(self.fail(Fault::ObjectSeparator)),
                        }
                    }
                }
            }
        }
        self.skip_whitespace();
        if self.at < self.units.len() {
            return Err(self.fail(Fault::Trailing));
        }
        Ok(())
    }

    fn key(&mut self, fault: Fault) -> JsonStep {
        if !self.at_byte(b'"') {
            return Err(self.fail(fault));
        }
        self.string()?;
        self.skip_whitespace();
        if !self.at_byte(b':') {
            return Err(self.fail(Fault::Colon));
        }
        self.at += 1;
        Ok(())
    }

    fn literal(&mut self, word: &[u8]) -> JsonStep {
        for &expected in word {
            if !self.at_byte(expected) {
                return Err(self.fail(Fault::Token));
            }
            self.at += 1;
        }
        Ok(())
    }

    fn string(&mut self) -> JsonStep {
        self.at += 1;
        loop {
            let Some(&unit) = self.units.get(self.at) else {
                return Err(self.fail(Fault::StringEnd));
            };
            match unit {
                0x22 => {
                    self.at += 1;
                    return Ok(());
                }
                0x5C => {
                    self.at += 1;
                    self.escape()?;
                }
                0x00..=0x1F => return Err(self.fail(Fault::Control)),
                _ => self.at += 1,
            }
        }
    }

    fn escape(&mut self) -> JsonStep {
        match self.byte() {
            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                self.at += 1;
                Ok(())
            }
            Some(b'u') => {
                self.at += 1;
                for _ in 0..4 {
                    if !self.byte().is_some_and(|byte| byte.is_ascii_hexdigit()) {
                        return Err(self.fail(Fault::UnicodeEscape));
                    }
                    self.at += 1;
                }
                Ok(())
            }
            None if self.at == self.units.len() => Err(self.fail(Fault::End)),
            _ => Err(self.fail(Fault::Escape)),
        }
    }

    fn number(&mut self) -> JsonStep {
        if self.at_byte(b'-') {
            self.at += 1;
            if !self.at_digit() {
                return Err(self.fail(Fault::Minus));
            }
        }
        if self.at_byte(b'0') {
            self.at += 1;
            if self.at_digit() {
                return Err(self.fail(Fault::LeadingZero));
            }
        } else {
            self.digits();
        }
        if self.at_byte(b'.') {
            self.at += 1;
            if !self.at_digit() {
                return Err(self.fail(Fault::Fraction));
            }
            self.digits();
        }
        if matches!(self.byte(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.byte(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !self.at_digit() {
                return Err(self.fail(Fault::Exponent));
            }
            self.digits();
        }
        Ok(())
    }

    fn digits(&mut self) {
        while self.at_digit() {
            self.at += 1;
        }
    }

    fn fail(&self, fault: Fault) -> Failure {
        Failure { at: self.at, fault }
    }
}

fn render_failure(source: &[u16], failure: Failure, text: Option<&str>) -> Vec<u16> {
    let position = || {
        text.and_then(|text| {
            utf16_offset_to_byte(text, failure.at)
                .and_then(|byte| utf16_json_error_position(text, byte))
        })
        .or_else(|| utf16_json_error_position_units(source, failure.at))
    };
    let prefix = match failure.fault {
        Fault::End => return js_units("Unexpected end of JSON input"),
        Fault::Token => return unexpected_token(source, failure.at, position),
        Fault::LeadingZero => return positioned("Unexpected number in JSON", position()),
        Fault::Property => EXPECTED_PROPERTY_OR_BRACE,
        Fault::DoubleQuotedProperty => EXPECTED_DOUBLE_QUOTED_PROPERTY,
        Fault::Colon => EXPECTED_COLON,
        Fault::ArraySeparator => EXPECTED_COMMA_OR_BRACKET,
        Fault::ObjectSeparator => EXPECTED_COMMA_OR_BRACE,
        Fault::StringEnd => "Unterminated string in JSON",
        Fault::Escape => "Bad escaped character in JSON",
        Fault::UnicodeEscape => "Bad Unicode escape in JSON",
        Fault::Control => "Bad control character in string literal in JSON",
        Fault::Minus => "No number after minus sign in JSON",
        Fault::Fraction => "Unterminated fractional number in JSON",
        Fault::Exponent => "Exponent part is missing a number in JSON",
        Fault::Trailing => "Unexpected non-whitespace character after JSON",
    };
    positioned(prefix, position())
}

fn utf16_offset_to_byte(source: &str, offset: usize) -> Option<usize> {
    let mut units = 0;
    for (byte, character) in source.char_indices() {
        if units == offset {
            return Some(byte);
        }
        units += character.len_utf16();
        if units > offset {
            return None;
        }
    }
    (units == offset).then_some(source.len())
}

fn positioned(prefix: &str, position: Option<Utf16JsonErrorPosition>) -> Vec<u16> {
    let Some(Utf16JsonErrorPosition {
        position,
        line,
        column,
    }) = position
    else {
        return Vec::new();
    };
    js_units(&format!(
        "{prefix} at position {position} (line {line} column {column})"
    ))
}

fn unexpected_token(
    units: &[u16],
    at: usize,
    position: impl FnOnce() -> Option<Utf16JsonErrorPosition>,
) -> Vec<u16> {
    let Some(&unit) = units.get(at) else {
        return js_units("Unexpected end of JSON input");
    };
    match unit {
        0x22 => positioned("Unexpected string in JSON", position()),
        0x2D | 0x30..=0x39 => positioned("Unexpected number in JSON", position()),
        _ if matches!(
            units,
            [
                0x5B, 0x6F, 0x62, 0x6A, 0x65, 0x63, 0x74, 0x20, 0x4F, 0x62, 0x6A, 0x65, 0x63, 0x74,
                0x5D
            ] | [0x4E, 0x61, 0x4E]
                | [0x49, 0x6E, 0x66, 0x69, 0x6E, 0x69, 0x74, 0x79]
                | [0x75, 0x6E, 0x64, 0x65, 0x66, 0x69, 0x6E, 0x65, 0x64]
        ) =>
        {
            let text = String::from_utf16_lossy(units);
            js_units(&format!("\"{text}\" is not valid JSON"))
        }
        _ => {
            let len = units.len();
            let mut out = js_units("Unexpected token '");
            match char::decode_utf16(units[at..].iter().copied()).next() {
                Some(Ok(character)) => {
                    out.extend(character.encode_utf16(&mut [0; 2]).iter().copied());
                }
                Some(Err(lone)) => out.push(lone.unpaired_surrogate()),
                None => out.push(unit),
            }
            out.extend(js_units("', "));
            let quoted = |out: &mut Vec<u16>, range: std::ops::Range<usize>| {
                out.push(0x22);
                out.extend_from_slice(&units[range]);
                out.push(0x22);
            };
            if len < 21 {
                quoted(&mut out, 0..len);
            } else if at < 10 {
                quoted(&mut out, 0..at + 10);
                out.extend(js_units("..."));
            } else if at < len - 10 {
                out.extend(js_units("..."));
                quoted(&mut out, at - 10..at + 10);
                out.extend(js_units("..."));
            } else {
                out.extend(js_units("..."));
                quoted(&mut out, at - 10..len);
            }
            out.extend(js_units(" is not valid JSON"));
            out
        }
    }
}

fn js_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[cfg(test)]
mod tests {
    use super::{json_parse_error, json_parse_error_utf16};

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
            (
                "\u{feff}{",
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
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

    #[test]
    fn utf16_entry_point_preserves_lone_surrogates_and_bom_offsets() {
        let source = [0xD800];
        let mut expected: Vec<u16> = "Unexpected token '".encode_utf16().collect();
        expected.push(0xD800);
        expected.extend("', \"".encode_utf16());
        expected.push(0xD800);
        expected.extend("\" is not valid JSON".encode_utf16());
        assert_eq!(json_parse_error_utf16(&source), Some(expected));
        assert_eq!(
            json_parse_error_utf16(&[0xFEFF, 0x7B]).map(|units| String::from_utf16_lossy(&units)),
            Some(
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)".to_owned()
            )
        );
    }
}
