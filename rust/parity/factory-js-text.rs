//! Text boundaries shared by Factory's JavaScript-compatible query parsers.

use indexmap::IndexMap;

/// ECMAScript WhiteSpace and LineTerminator, not Unicode's White_Space property.
pub(super) fn is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `Number.MAX_SAFE_INTEGER`, the bound of zod's `z.coerce.number().int()`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `z.coerce.number().int().min(1)` over the query value, with zod's issue messages.
///
/// Each issue is `expectedRevision: <message>`, joined by `"; "` as the vendor's `issueMessage` does.
pub(super) fn parse_expected_revision(raw: Option<&str>) -> Result<i64, String> {
    expected_revision_number(js_number(raw))
}

/// `z.number().int().min(1)` over a JSON body, without query-string coercion.
pub(super) fn parse_json_expected_revision(raw: Option<&serde_json::Value>) -> Result<i64, String> {
    use serde_json::Value;

    match raw {
        Some(Value::Number(number)) => {
            expected_revision_number(number.as_f64().unwrap_or(f64::NAN))
        }
        value => Err(format!(
            "expectedRevision: Invalid input: expected number, received {}",
            json_type(value)
        )),
    }
}

pub(super) fn json_type(raw: Option<&serde_json::Value>) -> &'static str {
    use serde_json::Value;

    match raw {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn expected_revision_number(number: f64) -> Result<i64, String> {
    let issue = |message: &str| format!("expectedRevision: {message}");
    if number.is_nan() {
        return Err(issue("Invalid input: expected number, received NaN"));
    }
    if number.is_infinite() {
        let received = if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        };
        return Err(issue(&format!(
            "Invalid input: expected number, received {received}"
        )));
    }
    if number.fract() != 0.0 {
        return Err(issue("Invalid input: expected int, received number"));
    }
    if number > MAX_SAFE_INTEGER {
        return Err(issue("Too big: expected int to be <=9007199254740991"));
    }
    let mut issues = Vec::new();
    if number < -MAX_SAFE_INTEGER {
        issues.push(issue("Too small: expected int to be >=-9007199254740991"));
    }
    if number < 1.0 {
        issues.push(issue("Too small: expected number to be >=1"));
    }
    if issues.is_empty() {
        return Ok(number as i64);
    }
    Err(issues.join("; "))
}

/// JavaScript `Number(text)` for the query value. Absent is `NaN`, as `Number(undefined)` is.
pub(super) fn js_number(raw: Option<&str>) -> f64 {
    let Some(raw) = raw else {
        return f64::NAN;
    };
    let text = raw.trim_matches(is_whitespace);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return radix_value(digits, radix);
        }
    }
    decimal_value(text)
}

fn radix_value(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value = 0.0_f64;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        value = value * f64::from(radix) + f64::from(digit);
    }
    value
}

/// The StrDecimalLiteral grammar, with an optional sign. Rejects what Rust's `f64` parser accepts
/// but JavaScript does not, such as `inf` and `nan`.
fn decimal_value(text: &str) -> f64 {
    let body = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if body == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

fn is_decimal_literal(body: &str) -> bool {
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(index) => (&body[..index], Some(&body[index + 1..])),
        None => (body, None),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok =
        (!int_part.is_empty() || !frac_part.is_empty()) && digits(int_part) && digits(frac_part);
    let exponent_ok = exponent.is_none_or(|exp| {
        let unsigned = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        !unsigned.is_empty() && digits(unsigned)
    });
    mantissa_ok && exponent_ok
}

/// V8's `JSON.parse` rejection message for a body `Response.json()` parses, or `None` when V8 accepts it.
///
/// Decoded as undici does: a leading UTF-8 BOM is dropped and invalid UTF-8 becomes U+FFFD.
/// Positions are UTF-16 code units, as V8 reports them.
pub(super) fn json_parse_error(source: &[u8]) -> Option<Vec<u16>> {
    let text = String::from_utf8_lossy(source.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(source));
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut parser = JsonScan {
        units: &units,
        at: 0,
    };
    parser
        .document()
        .err()
        .map(|failure| failure.render(&units, &text))
}

/// A JavaScript value as `Response.json()` yields it. Strings keep their UTF-16 code units, so a
/// lone surrogate escape stays a lone unit as V8 keeps it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum JsValue {
    Null,
    Bool(bool),
    Number(f64),
    String(Vec<u16>),
    Array(Vec<JsValue>),
    /// Own properties in insertion order; a repeated key keeps its first position.
    Object(IndexMap<Vec<u16>, JsValue>),
}

impl JsValue {
    /// The own property `key` of an object.
    pub(super) fn get(&self, key: &str) -> Option<&JsValue> {
        let Self::Object(fields) = self else {
            return None;
        };
        fields.get(key.encode_utf16().collect::<Vec<u16>>().as_slice())
    }
}

/// Builds the value `Response.json()` produces for a body V8 accepts, without recursion.
///
/// Validation runs first, so the builder sees only well-formed JSON.
pub(super) fn json_value(source: &[u8]) -> Result<JsValue, Vec<u16>> {
    if let Some(message) = json_parse_error(source) {
        return Err(message);
    }
    let text = String::from_utf8_lossy(source.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(source));
    let bytes = text.as_bytes();
    enum Frame {
        Array(Vec<JsValue>),
        Object(IndexMap<Vec<u16>, JsValue>, Vec<u16>),
    }
    let mut stack: Vec<Frame> = Vec::new();
    let mut at = skip_json_space(bytes, 0);
    'value: loop {
        let mut value = match bytes[at] {
            b'[' => {
                at = skip_json_space(bytes, at + 1);
                if bytes[at] == b']' {
                    at += 1;
                    JsValue::Array(Vec::new())
                } else {
                    stack.push(Frame::Array(Vec::new()));
                    continue 'value;
                }
            }
            b'{' => {
                at = skip_json_space(bytes, at + 1);
                if bytes[at] == b'}' {
                    at += 1;
                    JsValue::Object(IndexMap::new())
                } else {
                    let key = json_string(&text, &mut at);
                    at = skip_json_colon(bytes, at);
                    stack.push(Frame::Object(IndexMap::new(), key));
                    continue 'value;
                }
            }
            b'"' => JsValue::String(json_string(&text, &mut at)),
            _ => {
                let start = at;
                while !matches!(
                    bytes.get(at),
                    None | Some(b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r')
                ) {
                    at += 1;
                }
                json_literal(&text[start..at])
            }
        };
        loop {
            match stack.last_mut() {
                None => return Ok(value),
                Some(Frame::Array(items)) => items.push(value),
                Some(Frame::Object(map, key)) => {
                    map.insert(std::mem::take(key), value);
                }
            }
            at = skip_json_space(bytes, at);
            if bytes[at] == b',' {
                at = skip_json_space(bytes, at + 1);
                if let Some(Frame::Object(_, key)) = stack.last_mut() {
                    *key = json_string(&text, &mut at);
                    at = skip_json_colon(bytes, at);
                }
                continue 'value;
            }
            at += 1;
            value = match stack.pop() {
                Some(Frame::Array(items)) => JsValue::Array(items),
                Some(Frame::Object(map, _)) => JsValue::Object(map),
                None => unreachable!("the frame that took this value is still open"),
            };
        }
    }
}

/// A validated JSON literal: `null`, `true`, `false`, or a number. A number beyond f64 range
/// becomes Infinity, which `JSON.stringify` writes as `null`.
fn json_literal(literal: &str) -> JsValue {
    match literal {
        "null" => JsValue::Null,
        "true" => JsValue::Bool(true),
        "false" => JsValue::Bool(false),
        _ => JsValue::Number(
            literal
                .parse()
                .expect("json_parse_error accepted this number"),
        ),
    }
}

fn skip_json_space(bytes: &[u8], mut at: usize) -> usize {
    while matches!(bytes.get(at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        at += 1;
    }
    at
}

/// Past the `:` after an object key, and the space that follows it.
fn skip_json_colon(bytes: &[u8], at: usize) -> usize {
    skip_json_space(bytes, skip_json_space(bytes, at) + 1)
}

/// Decodes the string whose opening quote is at `*at`, leaving `*at` past its closing quote.
///
/// Escapes become their code units directly, so a lone surrogate escape stays one unit.
fn json_string(text: &str, at: &mut usize) -> Vec<u16> {
    let bytes = text.as_bytes();
    let mut out: Vec<u16> = Vec::new();
    let mut start = *at + 1;
    let mut index = start;
    loop {
        match bytes[index] {
            b'"' => {
                out.extend(text[start..index].encode_utf16());
                *at = index + 1;
                return out;
            }
            b'\\' => {
                out.extend(text[start..index].encode_utf16());
                let escape = bytes[index + 1];
                index += 2;
                match escape {
                    b'u' => {
                        out.push(json_hex4(&bytes[index..index + 4]));
                        index += 4;
                    }
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'n' => out.push(0x0A),
                    b'r' => out.push(0x0D),
                    b't' => out.push(0x09),
                    other => out.push(u16::from(other)),
                }
                start = index;
            }
            _ => index += 1,
        }
    }
}

fn json_hex4(digits: &[u8]) -> u16 {
    digits.iter().fold(0, |code, &digit| {
        (code << 4) | char::from(digit).to_digit(16).unwrap_or(0) as u16
    })
}

/// A rejection, as V8's `JsonParser` raises it.
enum JsonFailure {
    /// A specific V8 message at a position, reported even at end of input.
    At { prefix: &'static str, at: usize },
    /// `ReportUnexpectedToken`: the wording depends on the token found at `at`.
    Unexpected { at: usize },
}

impl JsonFailure {
    fn render(self, units: &[u16], text: &str) -> Vec<u16> {
        match self {
            Self::At { prefix, at } => js_units(&positioned(prefix, at, units)),
            Self::Unexpected { at } => unexpected_token(at, units, text),
        }
    }
}

/// V8's `ReportUnexpectedToken` message. The offending unit and its excerpt are copied raw, so a
/// lone surrogate stays one code unit for the caller to encode.
fn unexpected_token(at: usize, units: &[u16], text: &str) -> Vec<u16> {
    let Some(&unit) = units.get(at) else {
        return js_units("Unexpected end of JSON input");
    };
    match unit {
        0x22 => js_units(&positioned("Unexpected string in JSON", at, units)),
        0x2D | 0x30..=0x39 => js_units(&positioned("Unexpected number in JSON", at, units)),
        _ if matches!(text, "[object Object]" | "NaN" | "Infinity" | "undefined") => {
            js_units(&format!("\"{text}\" is not valid JSON"))
        }
        _ => {
            let len = units.len();
            let mut out = js_units("Unexpected token '");
            out.push(unit);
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

/// UTF-16 code units of ASCII or Rust text.
pub(super) fn js_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `JSON.stringify` of a value. The output is well-formed: a lone surrogate becomes a `\uXXXX`
/// escape, and a non-finite number becomes `null`.
pub(super) fn json_stringify(value: &JsValue) -> String {
    let mut out = String::new();
    write_js_json(value, &mut out);
    out
}

/// A JavaScript string as `JSON.stringify` writes it, quotes included.
pub(super) fn json_string_literal(units: &[u16]) -> String {
    let mut out = String::new();
    write_js_string(units, &mut out);
    out
}

/// `JSON.stringify(value, null, 2)`: the same escapes and key order as [`json_stringify`], laid
/// out with two-space indentation.
pub(super) fn json_stringify_indented(value: &JsValue) -> String {
    let mut out = String::new();
    write_js_json_indented(value, 0, &mut out);
    out
}

fn write_js_json_indented(value: &JsValue, depth: usize, out: &mut String) {
    match value {
        JsValue::Array(items) if !items.is_empty() => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline_indent(out, depth + 1);
                write_js_json_indented(item, depth + 1, out);
            }
            newline_indent(out, depth);
            out.push(']');
        }
        JsValue::Object(fields) if !fields.is_empty() => {
            out.push('{');
            for (index, (key, field)) in ordered_fields(fields).enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline_indent(out, depth + 1);
                write_js_string(key, out);
                out.push_str(": ");
                write_js_json_indented(field, depth + 1, out);
            }
            newline_indent(out, depth);
            out.push('}');
        }
        other => write_js_json(other, out),
    }
}

fn newline_indent(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn write_js_json(value: &JsValue, out: &mut String) {
    match value {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsValue::Number(number) if number.is_finite() => out.push_str(&js_number_string(*number)),
        JsValue::Number(_) => out.push_str("null"),
        JsValue::String(units) => write_js_string(units, out),
        JsValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js_json(item, out);
            }
            out.push(']');
        }
        JsValue::Object(fields) => {
            out.push('{');
            for (index, (key, field)) in ordered_fields(fields).enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js_string(key, out);
                out.push(':');
                write_js_json(field, out);
            }
            out.push('}');
        }
    }
}

/// An object's own keys in `OrdinaryOwnPropertyKeys` order: array indices ascending, then the
/// rest in insertion order.
fn ordered_fields(
    fields: &IndexMap<Vec<u16>, JsValue>,
) -> impl Iterator<Item = (&Vec<u16>, &JsValue)> {
    let mut indices: Vec<(u32, &Vec<u16>)> = fields
        .keys()
        .filter_map(|key| array_index(key).map(|index| (index, key)))
        .collect();
    indices.sort_unstable_by_key(|&(index, _)| index);
    indices
        .into_iter()
        .map(|(_, key)| key)
        .chain(fields.keys().filter(|key| array_index(key).is_none()))
        .map(|key| (key, &fields[key]))
}

/// The array index a property key names: a canonical decimal below 2^32 - 1.
fn array_index(key: &[u16]) -> Option<u32> {
    let [first, ..] = key else {
        return None;
    };
    if key.len() > 10 || (*first == u16::from(b'0') && key.len() > 1) {
        return None;
    }
    let mut value: u64 = 0;
    for &unit in key {
        let digit = u8::try_from(unit).ok().filter(u8::is_ascii_digit)?;
        value = value * 10 + u64::from(digit - b'0');
    }
    u32::try_from(value).ok().filter(|&index| index != u32::MAX)
}

fn write_js_string(units: &[u16], out: &mut String) {
    out.push('"');
    for unit in char::decode_utf16(units.iter().copied()) {
        match unit {
            Ok('"') => out.push_str("\\\""),
            Ok('\\') => out.push_str("\\\\"),
            Ok('\u{8}') => out.push_str("\\b"),
            Ok('\u{c}') => out.push_str("\\f"),
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c @ '\0'..='\u{1f}') => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            Ok(c) => out.push(c),
            Err(lone) => out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate())),
        }
    }
    out.push('"');
}

/// ECMA-262 `Number::toString` takes the even candidate when two shortest digit strings are equally
/// close to the value. Rust's shortest search does not, so an exact tie is resolved here. `None`
/// when the shortest digits are not tied.
fn ties_to_even(abs: f64, shortest: &str, exponent: i64) -> Option<(String, i64)> {
    let k = shortest.len();
    // Every finite f64 has an exact decimal expansion of at most 767 significant digits.
    let exact = format!("{abs:.1100e}");
    let (mantissa, exact_exponent) = exact.split_once('e')?;
    if exact_exponent.parse::<i64>().ok()? != exponent {
        return None;
    }
    let exact_digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let (lower, rest) = exact_digits.split_at(k);
    let tied = rest
        .strip_prefix('5')
        .is_some_and(|zeros| zeros.bytes().all(|b| b == b'0'));
    if !tied {
        return None;
    }
    let scale = exponent - k as i64 + 1;
    let lower: u64 = lower.parse().ok()?;
    let chosen = [lower, lower + 1]
        .into_iter()
        .filter(|candidate| format!("{candidate}e{scale}").parse::<f64>() == Ok(abs))
        .min_by_key(|candidate| candidate % 2)?;
    let digits = chosen.to_string();
    if digits.len() > k {
        Some(("1".to_owned(), exponent + 1))
    } else {
        Some((digits.trim_end_matches('0').to_owned(), exponent))
    }
}

/// JavaScript's `String(number)`: the shortest round-trip digits, laid out as `Number::toString` does.
pub(super) fn js_number_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return String::from(if value > 0.0 { "Infinity" } else { "-Infinity" });
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // `{:e}` prints the shortest round-trip digits as `d[.ddd]e<exponent>`.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("`{:e}` always prints an exponent");
    let shortest: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent = exponent
        .parse::<i64>()
        .expect("`{:e}` exponent is an integer");
    let (digits, exponent) =
        ties_to_even(value.abs(), &shortest, exponent).unwrap_or((shortest, exponent));
    let k = digits.len() as i64;
    let n = exponent + 1;
    let body = if (k..=21).contains(&n) {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if (1..=21).contains(&n) {
        let (int, frac) = digits.split_at(n as usize);
        format!("{int}.{frac}")
    } else if (-5..=0).contains(&n) {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exp = n - 1;
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let (head, tail) = digits.split_at(1);
        if tail.is_empty() {
            format!("{head}e{exp_sign}{}", exp.abs())
        } else {
            format!("{head}.{tail}e{exp_sign}{}", exp.abs())
        }
    };
    format!("{sign}{body}")
}

fn positioned(prefix: &str, at: usize, units: &[u16]) -> String {
    const LF: u16 = 0x0A;
    const CR: u16 = 0x0D;
    let mut line = 1;
    let mut line_start = 0;
    for (index, &unit) in units[..at].iter().enumerate() {
        if unit == LF || (unit == CR && units.get(index + 1) != Some(&LF)) {
            line += 1;
            line_start = index + 1;
        }
    }
    let column = at - line_start + 1;
    format!("{prefix} at position {at} (line {line} column {column})")
}

/// Recognizes JSON as V8 does, stopping at the first malformed token. Nesting is explicit, not recursive.
struct JsonScan<'a> {
    units: &'a [u16],
    at: usize,
}

type JsonStep = Result<(), JsonFailure>;

const EXPECTED_PROPERTY_OR_BRACE: &str = "Expected property name or '}' in JSON";
const EXPECTED_DOUBLE_QUOTED_PROPERTY: &str = "Expected double-quoted property name in JSON";
const EXPECTED_COLON: &str = "Expected ':' after property name in JSON";
const EXPECTED_COMMA_OR_BRACE: &str = "Expected ',' or '}' after property value in JSON";
const EXPECTED_COMMA_OR_BRACKET: &str = "Expected ',' or ']' after array element in JSON";

impl JsonScan<'_> {
    /// The ASCII byte at `at`; non-ASCII units match no JSON syntax.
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
        // `true` marks an open object, `false` an open array.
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
                        self.key(EXPECTED_PROPERTY_OR_BRACE)?;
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
                _ => return Err(JsonFailure::Unexpected { at: self.at }),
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
                            _ => {
                                return Err(JsonFailure::At {
                                    prefix: EXPECTED_COMMA_OR_BRACKET,
                                    at: self.at,
                                });
                            }
                        }
                    }
                    Some(true) => {
                        self.skip_whitespace();
                        match self.byte() {
                            Some(b',') => {
                                self.at += 1;
                                self.skip_whitespace();
                                self.key(EXPECTED_DOUBLE_QUOTED_PROPERTY)?;
                                continue 'value;
                            }
                            Some(b'}') => {
                                self.at += 1;
                                open.pop();
                            }
                            _ => {
                                return Err(JsonFailure::At {
                                    prefix: EXPECTED_COMMA_OR_BRACE,
                                    at: self.at,
                                });
                            }
                        }
                    }
                }
            }
        }
        self.skip_whitespace();
        if self.at < self.units.len() {
            return Err(JsonFailure::At {
                prefix: "Unexpected non-whitespace character after JSON",
                at: self.at,
            });
        }
        Ok(())
    }

    /// An object key and its colon; `expected` is the message when no key starts here.
    fn key(&mut self, expected: &'static str) -> JsonStep {
        if !self.at_byte(b'"') {
            return Err(JsonFailure::At {
                prefix: expected,
                at: self.at,
            });
        }
        self.string()?;
        self.skip_whitespace();
        if !self.at_byte(b':') {
            return Err(JsonFailure::At {
                prefix: EXPECTED_COLON,
                at: self.at,
            });
        }
        self.at += 1;
        Ok(())
    }

    fn literal(&mut self, word: &[u8]) -> JsonStep {
        for &expected in word {
            if !self.at_byte(expected) {
                return Err(JsonFailure::Unexpected { at: self.at });
            }
            self.at += 1;
        }
        Ok(())
    }

    fn string(&mut self) -> JsonStep {
        self.at += 1;
        loop {
            let Some(&unit) = self.units.get(self.at) else {
                return Err(JsonFailure::At {
                    prefix: "Unterminated string in JSON",
                    at: self.at,
                });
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
                0x00..=0x1F => {
                    return Err(JsonFailure::At {
                        prefix: "Bad control character in string literal in JSON",
                        at: self.at,
                    });
                }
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
                        return Err(JsonFailure::At {
                            prefix: "Bad Unicode escape in JSON",
                            at: self.at,
                        });
                    }
                    self.at += 1;
                }
                Ok(())
            }
            None if self.at == self.units.len() => Err(JsonFailure::Unexpected { at: self.at }),
            _ => Err(JsonFailure::At {
                prefix: "Bad escaped character in JSON",
                at: self.at,
            }),
        }
    }

    fn number(&mut self) -> JsonStep {
        if self.at_byte(b'-') {
            self.at += 1;
            if !self.at_digit() {
                return Err(JsonFailure::At {
                    prefix: "No number after minus sign in JSON",
                    at: self.at,
                });
            }
        }
        if self.at_byte(b'0') {
            self.at += 1;
            if self.at_digit() {
                return Err(JsonFailure::Unexpected { at: self.at });
            }
        } else {
            self.digits();
        }
        if self.at_byte(b'.') {
            self.at += 1;
            if !self.at_digit() {
                return Err(JsonFailure::At {
                    prefix: "Unterminated fractional number in JSON",
                    at: self.at,
                });
            }
            self.digits();
        }
        if matches!(self.byte(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.byte(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !self.at_digit() {
                return Err(JsonFailure::At {
                    prefix: "Exponent part is missing a number in JSON",
                    at: self.at,
                });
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_issues_match_zod() {
        assert_eq!(
            parse_expected_revision(None).unwrap_err(),
            "expectedRevision: Invalid input: expected number, received NaN"
        );
        assert_eq!(
            parse_expected_revision(Some("0.5")).unwrap_err(),
            "expectedRevision: Invalid input: expected int, received number"
        );
        assert_eq!(
            parse_expected_revision(Some("0")).unwrap_err(),
            "expectedRevision: Too small: expected number to be >=1"
        );
        assert_eq!(
            parse_expected_revision(Some("-1e20")).unwrap_err(),
            "expectedRevision: Too small: expected int to be >=-9007199254740991; expectedRevision: Too small: expected number to be >=1"
        );
        assert_eq!(
            parse_expected_revision(Some("1e20")).unwrap_err(),
            "expectedRevision: Too big: expected int to be <=9007199254740991"
        );
        assert_eq!(
            parse_expected_revision(Some(" \u{3000}0x1f\u{feff}")),
            Ok(31)
        );
        assert_eq!(parse_expected_revision(Some("5.")), Ok(5));
        assert_eq!(parse_expected_revision(Some("+.5e1")), Ok(5));
        assert!(parse_expected_revision(Some("inf")).is_err());
        assert!(parse_expected_revision(Some("NaN")).is_err());
    }

    /// Each message is what Node 24's `Response.json()` rejects with for the same bytes.
    #[test]
    fn json_parse_error_matches_v8_wording() {
        let cases: &[(&str, &str)] = &[
            (
                "{",
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
            ),
            ("", "Unexpected end of JSON input"),
            (
                "[1",
                "Expected ',' or ']' after array element in JSON at position 2 (line 1 column 3)",
            ),
            ("[1,", "Unexpected end of JSON input"),
            ("[1,]", "Unexpected token ']', \"[1,]\" is not valid JSON"),
            (
                "{\"a\":1,}",
                "Expected double-quoted property name in JSON at position 7 (line 1 column 8)",
            ),
            (
                "{\"a\"",
                "Expected ':' after property name in JSON at position 4 (line 1 column 5)",
            ),
            (
                "{\"a\":1 \"b\"}",
                "Expected ',' or '}' after property value in JSON at position 7 (line 1 column 8)",
            ),
            (
                "{a:1}",
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
            ),
            ("trx", "Unexpected token 'x', \"trx\" is not valid JSON"),
            ("tru", "Unexpected end of JSON input"),
            ("NaN", "\"NaN\" is not valid JSON"),
            ("[object Object]", "\"[object Object]\" is not valid JSON"),
            (
                "-",
                "No number after minus sign in JSON at position 1 (line 1 column 2)",
            ),
            (
                "01",
                "Unexpected number in JSON at position 1 (line 1 column 2)",
            ),
            (
                "1.x",
                "Unterminated fractional number in JSON at position 2 (line 1 column 3)",
            ),
            (
                "1e+",
                "Exponent part is missing a number in JSON at position 3 (line 1 column 4)",
            ),
            (
                "1 2",
                "Unexpected non-whitespace character after JSON at position 2 (line 1 column 3)",
            ),
            (
                "\"abc",
                "Unterminated string in JSON at position 4 (line 1 column 5)",
            ),
            (
                "\"a\u{1}b\"",
                "Bad control character in string literal in JSON at position 2 (line 1 column 3)",
            ),
            (
                "\"\\q\"",
                "Bad escaped character in JSON at position 2 (line 1 column 3)",
            ),
            (
                "\"\\u12G4\"",
                "Bad Unicode escape in JSON at position 5 (line 1 column 6)",
            ),
            (
                "\"\\u12",
                "Bad Unicode escape in JSON at position 5 (line 1 column 6)",
            ),
            ("\"\\", "Unexpected end of JSON input"),
            (
                "{\"aaaaaaaaaaaaaaaaaaaaaaaaa\": x}",
                "Unexpected token 'x', ...\"aaaaaaa\": x}\" is not valid JSON",
            ),
            (
                "hello world this is long not json!!",
                "Unexpected token 'h', \"hello worl\"... is not valid JSON",
            ),
            (
                "[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,x]",
                "Unexpected token 'x', ...\",20,21,22,x]\" is not valid JSON",
            ),
            (
                "{\"a\":\"b\"\n,\n}",
                "Expected double-quoted property name in JSON at position 11 (line 3 column 1)",
            ),
            (
                "\r\n\r\n{x",
                "Expected property name or '}' in JSON at position 5 (line 3 column 2)",
            ),
            (
                "\u{feff}{",
                "Expected property name or '}' in JSON at position 1 (line 1 column 2)",
            ),
        ];
        for (source, message) in cases {
            assert_eq!(
                json_parse_error(source.as_bytes())
                    .map(|units| String::from_utf16_lossy(&units))
                    .as_deref(),
                Some(*message),
                "source {source:?}"
            );
        }
    }

    #[test]
    fn json_parse_error_accepts_valid_documents() {
        for source in [
            "{\"x\":[1,-0.5e+3,\"a\\n\\u00e9\"]}",
            "\"x\\n\"",
            " \t\r\n null ",
            "\u{feff}[]",
        ] {
            assert_eq!(
                json_parse_error(source.as_bytes()),
                None,
                "source {source:?}"
            );
        }
    }

    #[test]
    fn json_value_builds_nested_documents_without_recursion() {
        let depth = 300;
        let source = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        let mut value = json_value(source.as_bytes()).expect("V8 accepts depth 300");
        for _ in 0..depth {
            let JsValue::Array(items) = value else {
                panic!("array level");
            };
            assert_eq!(items.len(), 1);
            value = items.into_iter().next().expect("one element");
        }
        assert_eq!(value, JsValue::Number(1.0));
    }

    #[test]
    fn json_value_keeps_escaped_surrogates_as_code_units() {
        let value = json_value(b"{\"a\":\"\\ud83d\\ude00\\ud800\\n\",\"b\":[1,{\"c\":null}]}")
            .expect("valid document");
        let mut expected: Vec<u16> = "\u{1F600}".encode_utf16().collect();
        expected.extend([0xD800, 0x0A]);
        assert_eq!(value.get("a"), Some(&JsValue::String(expected)));
    }

    #[test]
    fn json_value_reports_the_parse_error_v8_reports() {
        assert_eq!(
            json_value(b"[1,")
                .err()
                .map(|units| String::from_utf16_lossy(&units)),
            Some("Unexpected end of JSON input".to_owned()),
        );
    }

    #[test]
    fn json_value_strips_a_leading_bom() {
        let value = json_value(b"\xEF\xBB\xBF{\"skills\":[],\"total\":0}").expect("BOM is dropped");
        assert_eq!(value.get("total"), Some(&JsValue::Number(0.0)));
        assert_eq!(value.get("skills"), Some(&JsValue::Array(Vec::new())));
    }

    #[test]
    fn write_js_json_follows_json_stringify() {
        let value = json_value(
            b"{\"2\":1,\"b\":-0,\"1\":\"\\ud800\",\"a\":1e400,\"c\":[null,true,\"\\u0007\"]}",
        )
        .expect("valid document");
        let mut text = String::new();
        write_js_json(&value, &mut text);
        assert_eq!(
            text,
            r#"{"1":"\ud800","2":1,"b":0,"a":null,"c":[null,true,"\u0007"]}"#
        );
    }

    #[test]
    fn js_number_string_matches_number_to_string() {
        assert_eq!(js_number_string(10.0), "10");
        assert_eq!(js_number_string(-0.0), "0");
        assert_eq!(js_number_string(1e20), "100000000000000000000");
        assert_eq!(js_number_string(1e21), "1e+21");
        assert_eq!(js_number_string(1.5e-7), "1.5e-7");
        assert_eq!(js_number_string(0.000001), "0.000001");
        assert_eq!(js_number_string(123.456), "123.456");
        assert_eq!(js_number_string(f64::NEG_INFINITY), "-Infinity");
        // Exact halfway case: 258526298039682 + 0.125 is exact in f64, and ECMA-262 rounds the tie to the even digit `.12`.
        assert_eq!(
            js_number_string(-(258_526_298_039_682_f64 + 0.125)),
            "-258526298039682.12"
        );
    }

    /// `JSON.stringify` writes a lone surrogate as a lowercase `\uXXXX` escape and a non-finite
    /// number as `null`; key order follows `OrdinaryOwnPropertyKeys`.
    #[test]
    fn json_stringify_matches_node() {
        let mut fields = IndexMap::new();
        fields.insert(js_units("b"), JsValue::Number(f64::NAN));
        fields.insert(js_units("2"), JsValue::String(vec![0xd800]));
        fields.insert(js_units("a"), JsValue::Number(-0.0));
        assert_eq!(
            json_stringify(&JsValue::Object(fields)),
            r#"{"2":"\ud800","b":null,"a":0}"#
        );
    }
}
