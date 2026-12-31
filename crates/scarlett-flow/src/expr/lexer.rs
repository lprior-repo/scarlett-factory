#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token {
    Value(serde_json::Value),
    Name(String),
    Op(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Dot,
    End,
}

pub(crate) fn lex(source: &str) -> Result<Vec<Token>, String> {
    if source.len() > 4096 {
        return Err("expression exceeds 4096 bytes".into());
    }
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let token = match c {
            '(' => {
                i += 1;
                Token::LParen
            }
            ')' => {
                i += 1;
                Token::RParen
            }
            '[' => {
                i += 1;
                Token::LBracket
            }
            ']' => {
                i += 1;
                Token::RBracket
            }
            '{' => {
                i += 1;
                Token::LBrace
            }
            '}' => {
                i += 1;
                Token::RBrace
            }
            ',' => {
                i += 1;
                Token::Comma
            }
            ':' => {
                i += 1;
                Token::Colon
            }
            '.' => {
                i += 1;
                Token::Dot
            }
            '"' | '\'' => {
                let (v, n) = string(bytes, i, c as u8)?;
                i = n;
                Token::Value(serde_json::Value::String(v))
            }
            '0'..='9' => {
                let (v, n) = number(bytes, i)?;
                i = n;
                Token::Value(v)
            }
            '+' | '-' | '*' | '/' | '%' | '!' | '=' | '<' | '>' | '&' | '|' => {
                let (op, n) = operator(bytes, i)?;
                i = n;
                Token::Op(op)
            }
            '_' | 'a'..='z' | 'A'..='Z' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                let name = String::from_utf8(bytes[start..i].to_vec())
                    .map_err(|_| "invalid identifier")?;
                match name.as_str() {
                    "true" => Token::Value(serde_json::Value::Bool(true)),
                    "false" => Token::Value(serde_json::Value::Bool(false)),
                    "null" => Token::Value(serde_json::Value::Null),
                    "and" => Token::Op("and".into()),
                    "or" => Token::Op("or".into()),
                    "not" => Token::Op("not".into()),
                    "in" => Token::Op("in".into()),
                    _ => Token::Name(name),
                }
            }
            _ => return Err(format!("unexpected character at byte {i}")),
        };
        out.push(token);
        if out.len() > 2048 {
            return Err("expression has too many tokens".into());
        }
    }
    out.push(Token::End);
    Ok(out)
}

fn string(b: &[u8], mut i: usize, quote: u8) -> Result<(String, usize), String> {
    i += 1;
    let mut out = String::new();
    while i < b.len() {
        match b[i] {
            q if q == quote => return Ok((out, i + 1)),
            b'\\' => {
                i += 1;
                if i >= b.len() {
                    return Err("unterminated string".into());
                }
                match b[i] {
                    b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        let end = i + 1;
                        let esc =
                            std::str::from_utf8(&b[i - 1..end]).map_err(|_| "invalid escape")?;
                        let value: String = serde_json::from_str(&format!("\"{esc}\""))
                            .map_err(|_| "invalid escape")?;
                        out.push_str(&value);
                        i = end;
                    }
                    b'"' | b'\'' if b[i] == quote => {
                        out.push(b[i] as char);
                        i += 1;
                    }
                    b'u' => {
                        let end = i.checked_add(4).ok_or("invalid escape")?;
                        if end >= b.len() {
                            return Err("invalid escape".into());
                        }
                        let high = hex4(&b[i + 1..=end])?;
                        i = end + 1;
                        if (0xD800..=0xDBFF).contains(&high) {
                            if i + 5 >= b.len() || b[i] != b'\\' || b[i + 1] != b'u' {
                                return Err("invalid escape".into());
                            }
                            let low_end = i + 5;
                            let low = hex4(&b[i + 2..=low_end])?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid escape".into());
                            }
                            let scalar = 0x10000u32
                                + (u32::from(high - 0xD800) << 10)
                                + u32::from(low - 0xDC00);
                            let ch = char::from_u32(scalar).ok_or("invalid escape")?;
                            out.push(ch);
                            i = low_end + 1;
                        } else if (0xDC00..=0xDFFF).contains(&high) {
                            return Err("invalid escape".into());
                        } else {
                            let ch = char::from_u32(high as u32).ok_or("invalid escape")?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("invalid escape".into()),
                }
            }
            c if c < 0x20 => return Err("invalid string".into()),
            _ => {
                let text = std::str::from_utf8(&b[i..]).map_err(|_| "invalid string")?;
                let ch = text.chars().next().ok_or("invalid string")?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    Err("unterminated string".into())
}
fn hex4(bytes: &[u8]) -> Result<u16, String> {
    if bytes.len() != 4 {
        return Err("invalid escape".into());
    }
    let mut value = 0u16;
    for byte in bytes {
        value = value.checked_mul(16).ok_or("invalid escape")?;
        value += match byte {
            b'0'..=b'9' => u16::from(byte - b'0'),
            b'a'..=b'f' => u16::from(byte - b'a' + 10),
            b'A'..=b'F' => u16::from(byte - b'A' + 10),
            _ => return Err("invalid escape".into()),
        };
    }
    Ok(value)
}
fn number(b: &[u8], mut i: usize) -> Result<(serde_json::Value, usize), String> {
    let s = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        i += 1;
        if i < b.len() && matches!(b[i], b'+' | b'-') {
            i += 1;
        }
        let exponent = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exponent {
            return Err("invalid number".into());
        }
    }
    let t = std::str::from_utf8(&b[s..i]).map_err(|_| "invalid number")?;
    let v = serde_json::from_str(t).map_err(|_| "invalid number")?;
    Ok((v, i))
}
fn operator(b: &[u8], i: usize) -> Result<(String, usize), String> {
    for n in [2usize, 1] {
        if i + n <= b.len() {
            let s = std::str::from_utf8(&b[i..i + n]).map_err(|_| "invalid operator")?;
            if matches!(
                s,
                "==" | "!="
                    | "<="
                    | ">="
                    | "&&"
                    | "||"
                    | "+"
                    | "-"
                    | "*"
                    | "/"
                    | "%"
                    | "!"
                    | "<"
                    | ">"
                    | "="
            ) {
                return Ok((s.into(), i + n));
            }
        }
    }
    Err("invalid operator".into())
}
