use indexmap::IndexMap;

use crate::pg::js_value::{JsStr, JsValue};

const MAX_JSON_DEPTH: usize = 128;

pub fn parse_js(text: &str) -> Option<JsValue> {
    let mut parser = Parser { src: text, pos: 0 };
    parser.skip_ws();
    let value = parser.value(MAX_JSON_DEPTH)?;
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
        let whitespace = self.src.as_bytes().get(self.pos..).map_or(0, |bytes| {
            bytes
                .iter()
                .take_while(|byte| matches!(**byte, b' ' | b'\t' | b'\n' | b'\r'))
                .count()
        });
        self.pos += whitespace;
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self, remaining: usize) -> Option<JsValue> {
        match self.peek()? {
            b'{' => self.object(remaining.checked_sub(1)?),
            b'[' => self.array(remaining.checked_sub(1)?),
            b'"' => self.string().map(JsValue::Str),
            b't' => self.literal("true", JsValue::Bool(true)),
            b'f' => self.literal("false", JsValue::Bool(false)),
            b'n' => self.literal("null", JsValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn literal(&mut self, word: &str, value: JsValue) -> Option<JsValue> {
        let rest = self.src.get(self.pos..)?;
        if rest.starts_with(word) {
            self.pos += word.len();
            Some(value)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<JsValue> {
        let start = self.pos;
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        let text = self.src.get(start..self.pos)?;
        let number = match serde_json::from_str(text) {
            Ok(number) => number,
            Err(_) => return None,
        };
        Some(JsValue::Number(number))
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.pos;
        let digits = self.src.as_bytes().get(self.pos..).map_or(0, |bytes| {
            bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
        });
        self.pos += digits;
        (self.pos > start).then_some(())
    }

    fn string(&mut self) -> Option<JsStr> {
        self.pos += 1;
        let mut units = Vec::new();
        for _ in 0..=self.src.len() {
            match self.peek()? {
                b'"' => {
                    self.pos += 1;
                    return Some(units);
                }
                b'\\' => self.escape(&mut units)?,
                0..=0x1f => return None,
                _ => {
                    let c = self
                        .src
                        .get(self.pos..)
                        .and_then(|rest| rest.chars().next())?;
                    units.extend(c.encode_utf16(&mut [0; 2]).iter());
                    self.pos += c.len_utf8();
                }
            }
        }
        None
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
        match u16::from_str_radix(digits, 16) {
            Ok(value) => Some(value),
            Err(_) => None,
        }
    }

    fn array(&mut self, remaining: usize) -> Option<JsValue> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.eat(b']') {
            return Some(JsValue::Array(items));
        }
        for _ in 0..=self.src.len() {
            self.skip_ws();
            items.push(self.value(remaining)?);
            self.skip_ws();
            if self.eat(b']') {
                return Some(JsValue::Array(items));
            }
            if !self.eat(b',') {
                return None;
            }
        }
        None
    }

    fn object(&mut self, remaining: usize) -> Option<JsValue> {
        self.pos += 1;
        let mut entries = IndexMap::new();
        self.skip_ws();
        if self.eat(b'}') {
            return Some(JsValue::Object(entries));
        }
        for _ in 0..=self.src.len() {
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
            entries.insert(key, self.value(remaining)?);
            self.skip_ws();
            if self.eat(b'}') {
                return Some(JsValue::Object(entries));
            }
            if !self.eat(b',') {
                return None;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::parse_js;
    use crate::pg::js_value::JsValue;

    #[test]
    fn mixed_containers_share_one_depth_budget() {
        let nested = |depth| format!("{}0{}", "[{\"a\":".repeat(depth), "}]".repeat(depth));
        assert!(parse_js(&nested(64)).is_some());
        assert!(parse_js(&nested(65)).is_none());
    }

    #[test]
    fn accepts_leading_zeroes_in_fraction_and_exponent() -> Result<(), String> {
        let cases = [
            ("0.05", 0.05),
            ("0.00", 0.0),
            ("1e01", 10.0),
            ("-1e-02", -0.01),
            ("0.05E+02", 5.0),
            ("0", 0.0),
        ];
        for (literal, expected) in cases {
            let text = format!(r#"{{"format":2,"n":{literal}}}"#);
            let record = parse_js(&text).ok_or_else(|| format!("rejected {literal}"))?;
            let Some(JsValue::Number(value)) = record.get("n") else {
                return Err(format!("expected number for {literal}"));
            };
            assert_eq!(value.as_f64(), Some(expected), "{literal}");
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_json_number_grammar() {
        for literal in ["01", "-01", "00.5", "1.", "1e", "1e+", "1e-", "1e+-01"] {
            let text = format!(r#"{{"format":2,"n":{literal}}}"#);
            assert!(parse_js(&text).is_none(), "accepted {literal}");
        }
    }
}
