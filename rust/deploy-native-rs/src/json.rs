#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Self::Object(entries) => Some(entries.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn values(&self) -> Option<Vec<&Value>> {
        match self {
            Self::Array(items) => Some(items.iter().collect()),
            Self::Object(entries) => Some(entries.iter().map(|(_, v)| v).collect()),
            _ => None,
        }
    }
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    parser.skip_ws();
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing JSON content at byte {}", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_literal(b"null", Value::Null),
            Some(b't') => self.parse_literal(b"true", Value::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", Value::Bool(false)),
            Some(b'"') => self.parse_string().map(Value::String),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!(
                "unexpected JSON byte 0x{other:02x} at {}",
                self.pos
            )),
            None => Err(String::from("unexpected end of JSON input")),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], value: Value) -> Result<Value, String> {
        let end = self.pos.saturating_add(expected.len());
        if self.bytes.get(self.pos..end) == Some(expected) {
            self.pos = end;
            Ok(value)
        } else {
            Err(format!("invalid JSON literal at byte {}", self.pos))
        }
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid JSON number at byte {start}")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("invalid JSON fraction at byte {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("invalid JSON exponent at byte {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let slice = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| String::from("JSON number slice out of bounds"))?;
        let text = std::str::from_utf8(slice)
            .map_err(|err| format!("invalid UTF-8 in JSON number: {err}"))?;
        Ok(Value::Number(text.to_string()))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump() != Some(b'"') {
            return Err(format!("expected '\"' at byte {}", self.pos));
        }
        let mut out = String::new();
        loop {
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            if self.pos > start {
                let raw = self
                    .bytes
                    .get(start..self.pos)
                    .ok_or_else(|| String::from("JSON string slice out of bounds"))?;
                let chunk = std::str::from_utf8(raw)
                    .map_err(|err| format!("invalid UTF-8 in JSON string: {err}"))?;
                out.push_str(chunk);
            }
            match self.bump() {
                Some(b'"') => return Ok(out),
                Some(b'\\') => match self.bump() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000C}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let first = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&first) {
                            if self.bump() != Some(b'\\') || self.bump() != Some(b'u') {
                                return Err(format!(
                                    "missing low surrogate escape at byte {}",
                                    self.pos
                                ));
                            }
                            let second = self.parse_hex4()?;
                            let ch = char::decode_utf16([first, second])
                                .next()
                                .ok_or_else(|| String::from("empty surrogate decode"))?
                                .map_err(|_| String::from("invalid UTF-16 surrogate pair"))?;
                            out.push(ch);
                        } else {
                            let ch = char::from_u32(u32::from(first))
                                .ok_or_else(|| String::from("invalid unicode scalar"))?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("invalid escape sequence at byte {}", self.pos)),
                },
                Some(_) => return Err(format!("unescaped control byte at {}", self.pos)),
                None => return Err(String::from("unterminated JSON string")),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut acc: u16 = 0;
        for _ in 0..4 {
            let b = self
                .bump()
                .ok_or_else(|| String::from("truncated unicode escape"))?;
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return Err(format!("invalid hex digit at byte {}", self.pos)),
            };
            acc = (acc << 4) | digit;
        }
        Ok(acc)
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.bump();
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(Value::Array(items)),
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.bump();
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(Value::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Value::Object(entries)),
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_dx_build_nested_json_line() -> Result<(), String> {
        let line =
            r#"{"json":"{\"BuildsFinished\":{\"client\":{\"path\":\"/tmp/dist/public\"}}}"}"#;
        let outer = parse(line)?;
        let inner_text = outer
            .get("json")
            .and_then(|v| v.as_str())
            .ok_or_else(|| String::from("missing json field"))?;
        let inner = parse(inner_text)?;
        let path = inner
            .get("BuildsFinished")
            .and_then(|v| v.get("client"))
            .and_then(|v| v.get("path"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| String::from("missing client path"))?;
        assert_eq!(path, "/tmp/dist/public");
        Ok(())
    }

    #[test]
    fn parses_manifest_assets() -> Result<(), String> {
        let manifest = r#"{"assets":{"js":[{"bundled_path":"scarlett-web-abc123.js"}],"wasm":[{"bundled_path":"scarlett-web_bg-def456.wasm"}]}}"#;
        let parsed = parse(manifest)?;
        let assets_obj = parsed
            .get("assets")
            .and_then(|v| v.as_object())
            .ok_or_else(|| String::from("missing assets object"))?;
        let mut names = Vec::new();
        for (_, group) in assets_obj {
            for item in group
                .as_array()
                .ok_or_else(|| String::from("expected array"))?
            {
                if let Some(p) = item.get("bundled_path").and_then(|v| v.as_str()) {
                    names.push(p.to_string());
                }
            }
        }
        assert_eq!(
            names,
            vec![
                String::from("scarlett-web-abc123.js"),
                String::from("scarlett-web_bg-def456.wasm"),
            ]
        );
        Ok(())
    }
}
