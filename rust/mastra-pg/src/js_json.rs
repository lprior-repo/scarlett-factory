//! `JSON.parse` for stored content: like serde_json, but `\uXXXX` escapes are kept as raw
//! code units so lone surrogates (which JS produces from astral characters) parse.

use indexmap::IndexMap;

use crate::js_value::{JsStr, JsValue};

/// Parses a whole JSON document; `None` where `JSON.parse` would throw.
pub fn parse_js(text: &str) -> Option<JsValue> {
    let mut parser = Parser { src: text, pos: 0 };
    parser.skip_ws();
    let value = parser.value()?;
    parser.skip_ws();
    (parser.pos == text.len()).then_some(value)
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<JsValue> {
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(JsValue::Str),
            b't' => self.literal("true", JsValue::Bool(true)),
            b'f' => self.literal("false", JsValue::Bool(false)),
            b'n' => self.literal("null", JsValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn literal(&mut self, word: &str, value: JsValue) -> Option<JsValue> {
        self.src[self.pos..].starts_with(word).then(|| {
            self.pos += word.len();
            value
        })
    }

    fn number(&mut self) -> Option<JsValue> {
        let start = self.pos;
        self.eat(b'-');
        self.digits()?;
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        let number = serde_json::from_str(&self.src[start..self.pos]).ok()?;
        Some(JsValue::Number(number))
    }

    /// One or more decimal digits; a leading zero must stand alone, as in JSON.
    fn digits(&mut self) -> Option<()> {
        let start = self.pos;
        if self.peek() == Some(b'0') {
            self.pos += 1;
        } else {
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        (self.pos > start).then_some(())
    }

    fn string(&mut self) -> Option<JsStr> {
        self.pos += 1;
        let mut units = Vec::new();
        loop {
            match self.peek()? {
                b'"' => {
                    self.pos += 1;
                    return Some(units);
                }
                b'\\' => self.escape(&mut units)?,
                0..=0x1f => return None,
                _ => {
                    let c = self.src[self.pos..].chars().next()?;
                    units.extend(c.encode_utf16(&mut [0; 2]).iter());
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    fn escape(&mut self, units: &mut JsStr) -> Option<()> {
        self.pos += 1;
        let byte = self.peek()?;
        self.pos += 1;
        let unit = match byte {
            b'"' => u16::from(b'"'),
            b'\\' => u16::from(b'\\'),
            b'/' => u16::from(b'/'),
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => 0x0a,
            b'r' => 0x0d,
            b't' => 0x09,
            b'u' => self.hex4()?,
            _ => return None,
        };
        units.push(unit);
        Some(())
    }

    fn hex4(&mut self) -> Option<u16> {
        let digits = self.src.get(self.pos..self.pos + 4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.pos += 4;
        u16::from_str_radix(digits, 16).ok()
    }

    fn array(&mut self) -> Option<JsValue> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.eat(b']') {
            return Some(JsValue::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value()?);
            self.skip_ws();
            if self.eat(b']') {
                return Some(JsValue::Array(items));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn object(&mut self) -> Option<JsValue> {
        self.pos += 1;
        let mut entries = IndexMap::new();
        self.skip_ws();
        if self.eat(b'}') {
            return Some(JsValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.string()?;
            self.skip_ws();
            if !self.eat(b':') {
                return None;
            }
            self.skip_ws();
            entries.insert(key, self.value()?);
            self.skip_ws();
            if self.eat(b'}') {
                return Some(JsValue::Object(entries));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }
}
