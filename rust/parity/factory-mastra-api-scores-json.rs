//! V8 `JSON.parse` / `JSON.stringify` semantics for the score save body.
//! Strings keep their UTF-16 code units (lone surrogates included), objects keep JS
//! property order (canonical array-index keys ascending, then insertion order), and
//! numbers print with `Number::toString`. serde_json can represent none of these.

use std::collections::HashMap;

/// Deepest object/array nesting serde_json accepts; deeper bodies stay malformed.
const MAX_DEPTH: usize = 128;

/// The body is not JSON text. Carries no detail: callers report serde's message.
#[derive(Debug)]
pub(super) struct Malformed;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum JsValue {
    Null,
    Bool(bool),
    Number(f64),
    String(Vec<u16>),
    Array(Vec<JsValue>),
    Object(JsObject),
}

impl JsValue {
    /// Zod-style type name used in "expected object, received …" messages.
    pub(super) fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }

    /// A JS string from Rust text.
    pub(super) fn text(text: &str) -> Self {
        Self::String(text.encode_utf16().collect())
    }
}

/// A JS object: one slot per distinct key, duplicate keys keep their first position.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct JsObject {
    entries: Vec<(Vec<u16>, JsValue)>,
    positions: HashMap<Vec<u16>, usize>,
}

impl JsObject {
    /// `obj[key] = value` for a key that is already valid text.
    pub(super) fn insert(&mut self, key: &str, value: JsValue) {
        self.insert_units(key.encode_utf16().collect(), value);
    }

    /// `obj[key] = value` for a key given as UTF-16 code units.
    pub(super) fn insert_units(&mut self, key: Vec<u16>, value: JsValue) {
        if let Some(&slot) = self.positions.get(&key) {
            self.entries[slot].1 = value;
        } else {
            self.positions.insert(key.clone(), self.entries.len());
            self.entries.push((key, value));
        }
    }

    /// Moves a value out of its slot, leaving `null` behind; the object is then discarded.
    pub(super) fn take(&mut self, key: &str) -> Option<JsValue> {
        let units: Vec<u16> = key.encode_utf16().collect();
        let slot = *self.positions.get(&units)?;
        Some(std::mem::replace(&mut self.entries[slot].1, JsValue::Null))
    }

    /// `JSON.stringify(object)`.
    pub(super) fn to_json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by_key(|&slot| match array_index(&self.entries[slot].0) {
            Some(index) => (false, index, slot),
            None => (true, 0, slot),
        });
        out.push('{');
        for (position, slot) in order.into_iter().enumerate() {
            if position > 0 {
                out.push(',');
            }
            let (key, value) = &self.entries[slot];
            write_string(out, key);
            out.push(':');
            write_value(out, value);
        }
        out.push('}');
    }
}

/// Canonical array index (`"0"` … `"4294967294"`): the keys JS enumerates first, ascending.
fn array_index(key: &[u16]) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key[0] == u16::from(b'0') && key.len() > 1) {
        return None;
    }
    let mut value = 0_u64;
    for &unit in key {
        let digit = char::from_u32(u32::from(unit))?.to_digit(10)?;
        value = value * 10 + u64::from(digit);
    }
    u32::try_from(value).ok().filter(|&index| index != u32::MAX)
}

fn write_value(out: &mut String, value: &JsValue) {
    match value {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(true) => out.push_str("true"),
        JsValue::Bool(false) => out.push_str("false"),
        JsValue::Number(number) => write_number(out, *number),
        JsValue::String(units) => write_string(out, units),
        JsValue::Array(items) => {
            out.push('[');
            for (position, item) in items.iter().enumerate() {
                if position > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        JsValue::Object(object) => object.write(out),
    }
}

/// `JSON.stringify` string body: lone surrogates escape as `\uXXXX`, controls as `\u00XX`.
fn write_string(out: &mut String, units: &[u16]) {
    out.push('"');
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok('"') => out.push_str("\\\""),
            Ok('\\') => out.push_str("\\\\"),
            Ok('\u{8}') => out.push_str("\\b"),
            Ok('\u{c}') => out.push_str("\\f"),
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c) if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            Ok(c) => out.push(c),
            Err(lone) => out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate())),
        }
    }
    out.push('"');
}

/// `Number::toString` (ECMA-262 §6.1.6.1.20) over the shortest round-trip digits.
fn write_number(out: &mut String, number: f64) {
    if !number.is_finite() {
        out.push_str("null");
        return;
    }
    if number == 0.0 {
        out.push('0');
        return;
    }
    if number < 0.0 {
        out.push('-');
    }
    let scientific = format!("{:e}", number.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(|&c| c != '.').collect();
    let k = digits.len() as i64;
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    if k <= n && n <= 21 {
        out.push_str(&digits);
        out.extend(std::iter::repeat_n('0', (n - k) as usize));
    } else if 0 < n && n <= 21 {
        out.push_str(&digits[..n as usize]);
        out.push('.');
        out.push_str(&digits[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-n) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if n > 0 { '+' } else { '-' });
        out.push_str(&(n - 1).abs().to_string());
    }
}

/// `JSON.parse` over a request body. `TextDecoder` drops a leading byte-order mark and
/// replaces invalid UTF-8 with U+FFFD before the text is parsed.
pub(super) fn parse(bytes: &[u8]) -> Result<JsValue, Malformed> {
    let decoded = String::from_utf8_lossy(bytes);
    let text: &str = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);
    let mut parser = Parser { text, pos: 0 };
    let value = parser.value(0)?;
    parser.skip_ws();
    if parser.pos == text.len() {
        Ok(value)
    } else {
        Err(Malformed)
    }
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> Result<(), Malformed> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    fn keyword(&mut self, word: &str, value: JsValue) -> Result<JsValue, Malformed> {
        if self.text[self.pos..].starts_with(word) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(Malformed)
        }
    }

    fn value(&mut self, depth: usize) -> Result<JsValue, Malformed> {
        self.skip_ws();
        match self.peek().ok_or(Malformed)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(JsValue::String),
            b't' => self.keyword("true", JsValue::Bool(true)),
            b'f' => self.keyword("false", JsValue::Bool(false)),
            b'n' => self.keyword("null", JsValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(Malformed),
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsValue, Malformed> {
        if depth >= MAX_DEPTH {
            return Err(Malformed);
        }
        self.pos += 1;
        let mut object = JsObject::default();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsValue::Object(object));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.skip_ws();
            self.eat(b':')?;
            let value = self.value(depth + 1)?;
            object.insert_units(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsValue::Object(object));
                }
                _ => return Err(Malformed),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<JsValue, Malformed> {
        if depth >= MAX_DEPTH {
            return Err(Malformed);
        }
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsValue::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsValue::Array(items));
                }
                _ => return Err(Malformed),
            }
        }
    }

    fn string(&mut self) -> Result<Vec<u16>, Malformed> {
        self.eat(b'"')?;
        let mut units = Vec::new();
        loop {
            let c = self.text[self.pos..].chars().next().ok_or(Malformed)?;
            self.pos += c.len_utf8();
            match c {
                '"' => return Ok(units),
                '\\' => self.escape(&mut units)?,
                c if u32::from(c) < 0x20 => return Err(Malformed),
                c => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
    }

    fn escape(&mut self, units: &mut Vec<u16>) -> Result<(), Malformed> {
        let c = self.text[self.pos..].chars().next().ok_or(Malformed)?;
        self.pos += c.len_utf8();
        let unit = match c {
            '"' | '\\' | '/' => u16::from(u8::try_from(c).map_err(|_| Malformed)?),
            'b' => 0x08,
            'f' => 0x0c,
            'n' => 0x0a,
            'r' => 0x0d,
            't' => 0x09,
            'u' => self.hex4()?,
            _ => return Err(Malformed),
        };
        units.push(unit);
        Ok(())
    }

    fn hex4(&mut self) -> Result<u16, Malformed> {
        let digits = self.text.get(self.pos..self.pos + 4).ok_or(Malformed)?;
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Malformed);
        }
        self.pos += 4;
        u16::from_str_radix(digits, 16).map_err(|_| Malformed)
    }

    fn number(&mut self) -> Result<JsValue, Malformed> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => self.digits()?,
            _ => return Err(Malformed),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        self.text[start..self.pos]
            .parse::<f64>()
            .map(JsValue::Number)
            .map_err(|_| Malformed)
    }

    fn digits(&mut self) -> Result<(), Malformed> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == start {
            Err(Malformed)
        } else {
            Ok(())
        }
    }
}
