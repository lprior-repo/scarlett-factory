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

const MAX_SOURCE_BYTES: usize = 4096;
const MAX_TOKENS: usize = 2048;

pub(crate) fn lex(source: &str) -> Result<Vec<Token>, String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err("expression exceeds 4096 bytes".into());
    }
    let bytes = source.as_bytes();
    assert!(bytes.len() <= MAX_SOURCE_BYTES);
    assert!(bytes.len() == source.len());
    let mut position: usize = 0;
    let mut steps: usize = 0;
    let mut tokens: Vec<Token> = Vec::new();
    while position < bytes.len() {
        assert!(steps <= bytes.len());
        assert!(position < bytes.len());
        let current = match bytes.get(position) {
            Some(&byte) => byte,
            None => return Err("unexpected end of expression".into()),
        };
        if current.is_ascii_whitespace() {
            position = position.checked_add(1).ok_or("expression exceeds bounds")?;
        } else {
            assert!(tokens.len() <= MAX_TOKENS);
            if tokens.len() >= MAX_TOKENS {
                return Err("expression has too many tokens".into());
            }
            let (token, next_position) = next_token(bytes, position)?;
            assert!(next_position > position);
            assert!(next_position <= bytes.len());
            position = next_position;
            tokens.push(token);
        }
        steps = steps.checked_add(1).ok_or("expression exceeds bounds")?;
        assert!(steps <= bytes.len());
        assert!(position <= bytes.len());
    }
    assert!(position == bytes.len());
    assert!(steps <= bytes.len());
    tokens.push(Token::End);
    Ok(tokens)
}

fn next_token(bytes: &[u8], position: usize) -> Result<(Token, usize), String> {
    assert!(position < bytes.len());
    let byte = match bytes.get(position) {
        Some(&value) => value,
        None => return Err("unexpected end of expression".into()),
    };
    let outcome = match byte {
        b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b'.' => {
            let next = position.checked_add(1).ok_or("expression exceeds bounds")?;
            (punct_token(byte)?, next)
        }
        b'"' | b'\'' => string(bytes, position, byte)?,
        b'0'..=b'9' => number(bytes, position)?,
        b'+' | b'-' | b'*' | b'/' | b'%' | b'!' | b'=' | b'<' | b'>' | b'&' | b'|' => {
            operator(bytes, position)?
        }
        b'_' | b'a'..=b'z' | b'A'..=b'Z' => name_token(bytes, position)?,
        _ => return Err(format!("unexpected character at byte {position}")),
    };
    assert!(outcome.1 > position);
    assert!(outcome.1 <= bytes.len());
    Ok(outcome)
}

fn punct_token(byte: u8) -> Result<Token, String> {
    assert!(matches!(
        byte,
        b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b':' | b'.'
    ));
    assert!(byte < 128);
    let token = match byte {
        b'(' => Token::LParen,
        b')' => Token::RParen,
        b'[' => Token::LBracket,
        b']' => Token::RBracket,
        b'{' => Token::LBrace,
        b'}' => Token::RBrace,
        b',' => Token::Comma,
        b':' => Token::Colon,
        b'.' => Token::Dot,
        _ => return Err("invalid punctuation".into()),
    };
    assert!(matches!(
        token,
        Token::LParen
            | Token::RParen
            | Token::LBracket
            | Token::RBracket
            | Token::LBrace
            | Token::RBrace
            | Token::Comma
            | Token::Colon
            | Token::Dot
    ));
    Ok(token)
}

fn is_name_start(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphabetic()
}

fn is_name_continue(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric()
}

fn name_token(bytes: &[u8], start: usize) -> Result<(Token, usize), String> {
    assert!(start < bytes.len());
    let first = match bytes.get(start) {
        Some(&value) => value,
        None => return Err("invalid identifier".into()),
    };
    assert!(is_name_start(first));
    assert!(start <= bytes.len());
    let mut next: usize = start;
    for index in start..bytes.len() {
        assert!(index <= bytes.len());
        let candidate = match bytes.get(index) {
            Some(&value) => value,
            None => break,
        };
        if is_name_continue(candidate) {
            next = index.checked_add(1).ok_or("expression exceeds bounds")?;
            assert!(next > index);
        } else {
            break;
        }
    }
    assert!(next > start);
    assert!(next <= bytes.len());
    let slice = match bytes.get(start..next) {
        Some(value) => value,
        None => return Err("invalid identifier".into()),
    };
    let name = String::from_utf8(slice.to_vec()).map_err(|_| "invalid identifier")?;
    assert!(!name.is_empty());
    assert!(name.len() <= bytes.len());
    Ok((keyword_token(name), next))
}

fn keyword_token(name: String) -> Token {
    assert!(!name.is_empty());
    let token = match name.as_str() {
        "true" => Token::Value(serde_json::Value::Bool(true)),
        "false" => Token::Value(serde_json::Value::Bool(false)),
        "null" => Token::Value(serde_json::Value::Null),
        "and" => Token::Op("and".into()),
        "or" => Token::Op("or".into()),
        "not" => Token::Op("not".into()),
        "in" => Token::Op("in".into()),
        _ => Token::Name(name),
    };
    assert!(matches!(
        token,
        Token::Value(_) | Token::Op(_) | Token::Name(_)
    ));
    assert!(
        matches!(token, Token::Value(_))
            || matches!(token, Token::Op(_))
            || matches!(token, Token::Name(_))
    );
    token
}

fn string(b: &[u8], start: usize, quote: u8) -> Result<(Token, usize), String> {
    assert!(start < b.len());
    let opening = match b.get(start) {
        Some(&value) => value,
        None => return Err("unterminated string".into()),
    };
    assert!(opening == quote);
    assert!(quote == b'"' || quote == b'\'');
    let mut position: usize = start.checked_add(1).ok_or("unterminated string")?;
    let mut steps: usize = 0;
    let mut out = String::new();
    while position < b.len() {
        assert!(steps <= b.len());
        assert!(position < b.len());
        let byte = match b.get(position) {
            Some(&value) => value,
            None => return Err("unterminated string".into()),
        };
        if byte == quote {
            let next = position.checked_add(1).ok_or("unterminated string")?;
            assert!(next > position);
            assert!(next <= b.len());
            return Ok((Token::Value(serde_json::Value::String(out)), next));
        }
        if byte == b'\\' {
            let (decoded, next) = escape(b, position, quote)?;
            assert!(next > position);
            assert!(next <= b.len());
            out.push_str(&decoded);
            position = next;
        } else if byte < 0x20 {
            return Err("invalid string".into());
        } else {
            let suffix = match b.get(position..) {
                Some(value) => value,
                None => return Err("invalid string".into()),
            };
            let text = std::str::from_utf8(suffix).map_err(|_| "invalid string")?;
            let ch = text.chars().next().ok_or("invalid string")?;
            assert!(ch.len_utf8() > 0);
            assert!(ch.len_utf8() <= 4);
            position = position
                .checked_add(ch.len_utf8())
                .ok_or("invalid string")?;
            out.push(ch);
        }
        steps = steps.checked_add(1).ok_or("invalid string")?;
        assert!(steps <= b.len());
        assert!(position <= b.len());
    }
    assert!(position == b.len());
    assert!(steps <= b.len());
    Err("unterminated string".into())
}

fn escape(b: &[u8], slash: usize, quote: u8) -> Result<(String, usize), String> {
    assert!(slash < b.len());
    let marker = match b.get(slash) {
        Some(&value) => value,
        None => return Err("invalid escape".into()),
    };
    assert!(marker == b'\\');
    let code = slash.checked_add(1).ok_or("invalid escape")?;
    assert!(code <= b.len());
    assert!(code > slash);
    let byte = match b.get(code) {
        Some(&value) => value,
        None => return Err("invalid escape".into()),
    };
    let next = code.checked_add(1).ok_or("invalid escape")?;
    assert!(next > code);
    assert!(next <= b.len());
    let decoded = match byte {
        b'\\' => "\\".to_string(),
        b'/' => "/".to_string(),
        b'b' => "\u{0008}".to_string(),
        b'f' => "\u{000C}".to_string(),
        b'n' => "\n".to_string(),
        b'r' => "\r".to_string(),
        b't' => "\t".to_string(),
        b'"' | b'\'' => {
            if byte == quote {
                char::from(byte).to_string()
            } else {
                return Err("invalid escape".into());
            }
        }
        b'u' => {
            let (text, unicode_next) = unicode_escape(b, code)?;
            assert!(unicode_next > code);
            assert!(unicode_next <= b.len());
            return Ok((text, unicode_next));
        }
        _ => return Err("invalid escape".into()),
    };
    assert!(!decoded.is_empty());
    assert!(decoded.len() <= 1);
    Ok((decoded, next))
}

fn unicode_escape(b: &[u8], u_position: usize) -> Result<(String, usize), String> {
    assert!(u_position < b.len());
    let marker = match b.get(u_position) {
        Some(&value) => value,
        None => return Err("invalid escape".into()),
    };
    assert!(marker == b'u');
    let first_end = u_position.checked_add(4).ok_or("invalid escape")?;
    assert!(first_end >= u_position);
    let first_start = u_position.checked_add(1).ok_or("invalid escape")?;
    let first_slice_end = first_end.checked_add(1).ok_or("invalid escape")?;
    let first_slice = match b.get(first_start..first_slice_end) {
        Some(value) => value,
        None => return Err("invalid escape".into()),
    };
    let high = hex4(first_slice)?;
    let next = first_end.checked_add(1).ok_or("invalid escape")?;
    assert!(next > first_end);
    assert!(next <= b.len());
    if (0xD800..=0xDBFF).contains(&high) {
        return surrogate_pair(b, next, high);
    }
    if (0xDC00..=0xDFFF).contains(&high) {
        return Err("invalid escape".into());
    }
    let ch = char::from_u32(u32::from(high)).ok_or("invalid escape")?;
    assert!(ch.len_utf8() > 0);
    Ok((ch.to_string(), next))
}

fn surrogate_pair(b: &[u8], slash: usize, high: u16) -> Result<(String, usize), String> {
    assert!(slash <= b.len());
    assert!((0xD800..=0xDBFF).contains(&high));
    let low_end = slash.checked_add(5).ok_or("invalid escape")?;
    assert!(low_end >= slash);
    let first = match b.get(slash) {
        Some(&value) => value,
        None => return Err("invalid escape".into()),
    };
    let second_position = slash.checked_add(1).ok_or("invalid escape")?;
    let second = match b.get(second_position) {
        Some(&value) => value,
        None => return Err("invalid escape".into()),
    };
    if first != b'\\' || second != b'u' {
        return Err("invalid escape".into());
    }
    let low_start = slash.checked_add(2).ok_or("invalid escape")?;
    let low_slice_end = low_end.checked_add(1).ok_or("invalid escape")?;
    let low_slice = match b.get(low_start..low_slice_end) {
        Some(value) => value,
        None => return Err("invalid escape".into()),
    };
    let low = hex4(low_slice)?;
    if !(0xDC00..=0xDFFF).contains(&low) {
        return Err("invalid escape".into());
    }
    assert!((0xDC00..=0xDFFF).contains(&low));
    let high_offset = high.checked_sub(0xD800).ok_or("invalid escape")?;
    let low_offset = low.checked_sub(0xDC00).ok_or("invalid escape")?;
    let shifted = u32::from(high_offset)
        .checked_shl(10)
        .ok_or("invalid escape")?;
    let combined = u32::from(low_offset)
        .checked_add(shifted)
        .ok_or("invalid escape")?;
    let scalar = 0x10000u32.checked_add(combined).ok_or("invalid escape")?;
    let ch = char::from_u32(scalar).ok_or("invalid escape")?;
    let next = low_end.checked_add(1).ok_or("invalid escape")?;
    assert!(next > slash);
    assert!(next <= b.len());
    Ok((ch.to_string(), next))
}

fn hex4(bytes: &[u8]) -> Result<u16, String> {
    assert!(bytes.len() == 4);
    let mut value: u16 = 0;
    let mut steps: usize = 0;
    for byte in bytes.iter() {
        assert!(steps < bytes.len());
        let digit = match byte {
            b'0'..=b'9' => u16::from(byte.checked_sub(b'0').ok_or("invalid escape")?),
            b'a'..=b'f' => {
                let offset = byte.checked_sub(b'a').ok_or("invalid escape")?;
                u16::from(offset).checked_add(10).ok_or("invalid escape")?
            }
            b'A'..=b'F' => {
                let offset = byte.checked_sub(b'A').ok_or("invalid escape")?;
                u16::from(offset).checked_add(10).ok_or("invalid escape")?
            }
            _ => return Err("invalid escape".into()),
        };
        assert!(digit <= 15);
        value = value.checked_mul(16).ok_or("invalid escape")?;
        value = value.checked_add(digit).ok_or("invalid escape")?;
        steps = steps.checked_add(1).ok_or("invalid escape")?;
        assert!(steps <= bytes.len());
    }
    assert!(steps == bytes.len());
    Ok(value)
}

fn scan_digits(b: &[u8], from: usize) -> usize {
    assert!(from <= b.len());
    let mut next: usize = from;
    for index in from..b.len() {
        assert!(index <= b.len());
        let byte = match b.get(index) {
            Some(&value) => value,
            None => break,
        };
        if byte.is_ascii_digit() {
            next = index + 1;
            assert!(next > index);
        } else {
            break;
        }
    }
    assert!(next >= from);
    assert!(next <= b.len());
    next
}

fn number(b: &[u8], start: usize) -> Result<(Token, usize), String> {
    assert!(start < b.len());
    let first = match b.get(start) {
        Some(&value) => value,
        None => return Err("invalid number".into()),
    };
    assert!(first.is_ascii_digit());
    assert!(start <= b.len());
    let mut position = scan_digits(b, start);
    assert!(position > start);
    assert!(position <= b.len());
    if let Some(&dot) = b.get(position)
        && dot == b'.'
    {
        position = position.checked_add(1).ok_or("invalid number")?;
        position = scan_digits(b, position);
    }
    if let Some(&marker) = b.get(position)
        && (marker == b'e' || marker == b'E')
    {
        position = position.checked_add(1).ok_or("invalid number")?;
        if let Some(&sign) = b.get(position)
            && (sign == b'+' || sign == b'-')
        {
            position = position.checked_add(1).ok_or("invalid number")?;
        }
        let exponent_start = position;
        position = scan_digits(b, position);
        assert!(position >= exponent_start);
        assert!(position <= b.len());
        if position == exponent_start {
            return Err("invalid number".into());
        }
    }
    assert!(position > start);
    assert!(position <= b.len());
    let slice = match b.get(start..position) {
        Some(value) => value,
        None => return Err("invalid number".into()),
    };
    let text = std::str::from_utf8(slice).map_err(|_| "invalid number")?;
    let value = serde_json::from_str(text).map_err(|_| "invalid number")?;
    Ok((Token::Value(value), position))
}

fn operator(b: &[u8], position: usize) -> Result<(Token, usize), String> {
    assert!(position < b.len());
    let first = match b.get(position) {
        Some(&value) => value,
        None => return Err("invalid operator".into()),
    };
    assert!(matches!(
        first,
        b'+' | b'-' | b'*' | b'/' | b'%' | b'!' | b'=' | b'<' | b'>' | b'&' | b'|'
    ));
    for &length in [2usize, 1].iter() {
        assert!(length >= 1);
        assert!(length <= 2);
        let end = match position.checked_add(length) {
            Some(value) => value,
            None => continue,
        };
        if end > b.len() {
            continue;
        }
        let slice = match b.get(position..end) {
            Some(value) => value,
            None => continue,
        };
        let text = match std::str::from_utf8(slice) {
            Ok(value) => value,
            Err(_) => continue,
        };
        assert!(text.len() == length);
        if matches!(
            text,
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
            assert!(end > position);
            assert!(end <= b.len());
            return Ok((Token::Op(text.into()), end));
        }
    }
    Err("invalid operator".into())
}
