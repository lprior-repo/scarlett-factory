use indexmap::IndexMap;
pub fn is_whitespace(c: char) -> bool {
    crate::contracts::js_whitespace(c)
}
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_whitespace)
}
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
pub fn parse_expected_revision(raw: Option<&str>) -> Result<i64, String> {
    expected_revision_number(js_number(raw))
}
pub fn parse_json_expected_revision(raw: Option<&serde_json::Value>) -> Result<i64, String> {
    use serde_json::Value;
    match raw {
        Some(Value::Number(number)) => {
            let number = match number.as_f64() {
                Some(number) => number,
                None => f64::NAN,
            };
            expected_revision_number(number)
        }
        value => Err(format!(
            "expectedRevision: Invalid input: expected number, received {}",
            json_type(value)
        )),
    }
}
pub fn json_type(raw: Option<&serde_json::Value>) -> &'static str {
    raw.map_or("undefined", json_type_name)
}
pub fn json_type_name(value: &serde_json::Value) -> &'static str {
    use serde_json::Value;
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
pub fn js_truthy(value: &serde_json::Value) -> bool {
    use serde_json::Value;
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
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
pub fn js_number(raw: Option<&str>) -> f64 {
    crate::contracts::js_json::js_number(raw)
}
pub fn json_parse_error(source: &[u8]) -> Option<Vec<u16>> {
    let text = String::from_utf8_lossy(source);
    let units: Vec<u16> = text.encode_utf16().collect();
    crate::contracts::v8_json_diagnostic::json_parse_error_utf16(&units)
}
#[derive(Debug, Clone, PartialEq)]
pub enum JsValue {
    Null,
    Bool(bool),
    Number(f64),
    String(Vec<u16>),
    Array(Vec<JsValue>),
    Object(IndexMap<Vec<u16>, JsValue>),
}
impl JsValue {
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        let Self::Object(fields) = self else {
            return None;
        };
        fields.get(key.encode_utf16().collect::<Vec<u16>>().as_slice())
    }
}
pub fn json_value(source: &[u8]) -> Result<JsValue, Vec<u16>> {
    if let Some(message) = json_parse_error(source) {
        return Err(message);
    }
    let text = match source.strip_prefix(b"\xEF\xBB\xBF") {
        Some(stripped) => String::from_utf8_lossy(stripped),
        None => String::from_utf8_lossy(source),
    };
    let bytes = text.as_bytes();
    let mut stack: Vec<Frame> = Vec::new();
    let mut at = skip_json_space(bytes, 0);
    'value: for _ in 0..=bytes.len() {
        let byte = match bytes.get(at) {
            Some(&b) => b,
            None => return Err(unexpected_end_error()),
        };
        let value = match byte {
            b'[' => {
                at = skip_json_space(bytes, at + 1);
                if bytes.get(at).copied() == Some(b']') {
                    at += 1;
                    JsValue::Array(Vec::new())
                } else {
                    stack.push(Frame::Array(Vec::new()));
                    continue 'value;
                }
            }
            b'{' => {
                at = skip_json_space(bytes, at + 1);
                if bytes.get(at).copied() == Some(b'}') {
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
            _ => json_atom(&text, bytes, &mut at),
        };
        match advance(&mut stack, value, &text, bytes, &mut at) {
            Some(done) => return Ok(done),
            None => continue 'value,
        }
    }
    Err(unexpected_end_error())
}

enum Frame {
    Array(Vec<JsValue>),
    Object(IndexMap<Vec<u16>, JsValue>, Vec<u16>),
}

fn json_literal_end(bytes: &[u8], at: usize) -> usize {
    for index in at..bytes.len() {
        match bytes.get(index) {
            Some(b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r') => return index,
            _ => {}
        }
    }
    bytes.len()
}

fn json_atom(text: &str, bytes: &[u8], at: &mut usize) -> JsValue {
    let start = *at;
    *at = json_literal_end(bytes, start);
    match text.get(start..*at) {
        Some(literal) => json_literal(literal),
        None => JsValue::Null,
    }
}

fn advance(
    stack: &mut Vec<Frame>,
    mut value: JsValue,
    text: &str,
    bytes: &[u8],
    at: &mut usize,
) -> Option<JsValue> {
    let frames = stack.len();
    for _ in 0..=frames {
        match stack.last_mut() {
            None => return Some(value),
            Some(Frame::Array(items)) => items.push(value),
            Some(Frame::Object(map, key)) => {
                map.insert(std::mem::take(key), value);
            }
        }
        *at = skip_json_space(bytes, *at);
        if bytes.get(*at).copied() == Some(b',') {
            *at = skip_json_space(bytes, *at + 1);
            if let Some(Frame::Object(_, key)) = stack.last_mut() {
                *key = json_string(text, at);
                *at = skip_json_colon(bytes, *at);
            }
            return None;
        }
        *at += 1;
        value = match stack.pop() {
            Some(Frame::Array(items)) => JsValue::Array(items),
            Some(Frame::Object(map, _)) => JsValue::Object(map),
            None => return Some(JsValue::Null),
        };
    }
    Some(value)
}
fn unexpected_end_error() -> Vec<u16> {
    "Unexpected end of JSON input".encode_utf16().collect()
}
fn json_literal(literal: &str) -> JsValue {
    match literal {
        "null" => JsValue::Null,
        "true" => JsValue::Bool(true),
        "false" => JsValue::Bool(false),
        _ => match literal.parse() {
            Ok(number) => JsValue::Number(number),
            Err(_) => JsValue::Null,
        },
    }
}
fn skip_json_space(bytes: &[u8], at: usize) -> usize {
    for index in at..bytes.len() {
        match bytes.get(index) {
            Some(b' ' | b'\t' | b'\n' | b'\r') => {}
            _ => return index,
        }
    }
    bytes.len()
}
fn skip_json_colon(bytes: &[u8], at: usize) -> usize {
    skip_json_space(bytes, skip_json_space(bytes, at) + 1)
}
fn json_string(text: &str, at: &mut usize) -> Vec<u16> {
    let bytes = text.as_bytes();
    let mut out: Vec<u16> = Vec::new();
    let mut start = *at + 1;
    let mut index = start;
    for _ in start..bytes.len() {
        if index >= bytes.len() {
            break;
        }
        match bytes.get(index) {
            Some(b'"') => {
                if let Some(segment) = text.get(start..index) {
                    out.extend(segment.encode_utf16());
                }
                *at = index + 1;
                return out;
            }
            Some(b'\\') => {
                if let Some(segment) = text.get(start..index) {
                    out.extend(segment.encode_utf16());
                }
                let escape = match bytes.get(index + 1) {
                    Some(escape) => *escape,
                    None => break,
                };
                index += 2;
                match escape {
                    b'u' => {
                        match bytes.get(index..index + 4) {
                            Some(digits) => out.push(json_hex4(digits)),
                            None => break,
                        }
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
    *at = index;
    out
}
fn json_hex4(digits: &[u8]) -> u16 {
    digits.iter().fold(0u16, |code, &digit| {
        let value = match char::from(digit).to_digit(16) {
            Some(value) => value,
            None => 0,
        };
        let value = match u16::try_from(value) {
            Ok(value) => value,
            Err(_) => 0,
        };
        (code << 4) | value
    })
}
pub fn js_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}
pub fn json_stringify(value: &JsValue) -> String {
    let mut out = String::new();
    write_js_json(value, &mut out);
    out
}
pub fn json_string_literal(units: &[u16]) -> String {
    let mut out = String::new();
    write_js_string(units, &mut out);
    out
}
fn write_js_json(value: &JsValue, out: &mut String) {
    enum Task<'a> {
        Visit(&'a JsValue),
        Key(&'a [u16]),
        Token(char),
    }
    let mut stack = vec![Task::Visit(value)];
    while let Some(task) = stack.pop() {
        let value = match task {
            Task::Visit(value) => value,
            Task::Key(key) => {
                write_js_string(key, out);
                out.push(':');
                continue;
            }
            Task::Token(c) => {
                out.push(c);
                continue;
            }
        };
        match value {
            JsValue::Null => out.push_str("null"),
            JsValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            JsValue::Number(number) if number.is_finite() => {
                out.push_str(&js_number_string(*number))
            }
            JsValue::Number(_) => out.push_str("null"),
            JsValue::String(units) => write_js_string(units, out),
            JsValue::Array(items) => {
                out.push('[');
                stack.push(Task::Token(']'));
                for (index, item) in items.iter().enumerate().rev() {
                    stack.push(Task::Visit(item));
                    if index > 0 {
                        stack.push(Task::Token(','));
                    }
                }
            }
            JsValue::Object(fields) => {
                out.push('{');
                stack.push(Task::Token('}'));
                for (index, (key, item)) in ordered_fields(fields)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .enumerate()
                    .rev()
                {
                    stack.push(Task::Visit(item));
                    stack.push(Task::Key(key));
                    if index > 0 {
                        stack.push(Task::Token(','));
                    }
                }
            }
        }
    }
}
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
        .filter_map(|key| fields.get_key_value(key))
}
fn array_index(key: &[u16]) -> Option<u32> {
    crate::contracts::js_json::array_index_units(key)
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
pub fn js_number_string(value: f64) -> String {
    ryu_js::Buffer::new().format(value).to_owned()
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
    fn json_value_empty_input_returns_parse_error_not_ok_null() {
        assert_eq!(
            json_value(b"")
                .err()
                .map(|units| String::from_utf16_lossy(&units)),
            Some("Unexpected end of JSON input".to_owned())
        );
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
        assert_eq!(
            js_number_string(-(258_526_298_039_682_f64 + 0.125)),
            "-258526298039682.12"
        );
    }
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
