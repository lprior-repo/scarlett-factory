//! GitLab issue-page cursor codec, matching the pinned integration.js implementation.
use serde_json::Value;

use crate::gitlab_reference::{decode_prefixed, encode_prefixed};

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A decoded pagination position. `f64` preserves JavaScript's numeric representation,
/// including negative zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageCursor {
    pub source: f64,
    pub page: f64,
}

/// Serialize a cursor payload with JavaScript-compatible JSON, then encode it as base64url.
pub fn encode_page_cursor(cursor: &Value) -> String {
    encode_prefixed("", cursor)
}

/// An absent or empty cursor starts at the first page; malformed tokens return `None`.
pub fn decode_page_cursor(value: Option<&str>) -> Option<PageCursor> {
    let Some(encoded) = value.filter(|encoded| !encoded.is_empty()) else {
        return Some(PageCursor {
            source: 0.0,
            page: 1.0,
        });
    };
    let payload = decode_prefixed(encoded, "")?;
    let source = safe_integer(payload.get("source"))?;
    let page = safe_integer(payload.get("page"))?;
    if source < 0.0 || page < 1.0 {
        return None;
    }
    Some(PageCursor { source, page })
}

fn safe_integer(value: Option<&Value>) -> Option<f64> {
    let Value::Number(number) = value? else {
        return None;
    };
    let number = number.as_f64()?;
    (number.is_finite() && number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER)
        .then_some(number)
}

#[cfg(test)]
mod tests {
    use super::{PageCursor, decode_page_cursor, encode_page_cursor};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;

    fn encoded_json(json: &str) -> String {
        URL_SAFE_NO_PAD.encode(json)
    }

    #[test]
    fn encoding_uses_js_json_and_unpadded_base64url() {
        assert_eq!(
            encode_page_cursor(&json!({"source": 2.0, "page": 3})),
            URL_SAFE_NO_PAD.encode(r#"{"source":2,"page":3}"#)
        );
    }

    #[test]
    fn missing_or_empty_cursor_starts_at_the_first_page() {
        let expected = Some(PageCursor {
            source: 0.0,
            page: 1.0,
        });
        assert_eq!(decode_page_cursor(None), expected);
        assert_eq!(decode_page_cursor(Some("")), expected);
    }

    #[test]
    fn malformed_json_and_invalid_cursor_fields_return_none() {
        ["not-json", "null", "[]", "{}", r#"{"source":0}"#]
            .iter()
            .for_each(|text| assert_eq!(decode_page_cursor(Some(&encoded_json(text))), None));
        [
            r#"{"source":-1,"page":1}"#,
            r#"{"source":0,"page":0}"#,
            r#"{"source":1.5,"page":1}"#,
            r#"{"source":9007199254740992,"page":1}"#,
            r#"{"source":"0","page":1}"#,
            r#"{"source":0,"page":true}"#,
        ]
        .iter()
        .for_each(|text| assert_eq!(decode_page_cursor(Some(&encoded_json(text))), None));
    }

    #[test]
    fn node_tolerant_base64url_alphabets_padding_and_ignored_code_units() {
        let encoded = encode_page_cursor(&json!({"source": 2, "page": 7, "extra": "~~~???"}));
        let padded = format!("{encoded}==");
        let standard_alphabet = encoded.replace('-', "+").replace('_', "/");
        let with_noise = format!("!{encoded}?#");
        for input in [&padded, &standard_alphabet, &with_noise] {
            assert_eq!(
                decode_page_cursor(Some(input)),
                Some(PageCursor {
                    source: 2.0,
                    page: 7.0,
                })
            );
        }
    }

    #[test]
    fn numeric_validation_requires_json_numbers_before_number_coercion() {
        for text in [
            r#"{"source":"2","page":3}"#,
            r#"{"source":2,"page":"3"}"#,
            r#"{"source":true,"page":3}"#,
        ] {
            assert_eq!(decode_page_cursor(Some(&encoded_json(text))), None);
        }
        let cursor = decode_page_cursor(Some(&encoded_json(r#"{"source":-0,"page":1}"#)));
        assert!(cursor.is_some_and(|cursor| cursor.source == 0.0
            && cursor.source.is_sign_negative()
            && cursor.page == 1.0));
    }

    #[test]
    fn decodes_decimals_with_javascript_binary64_rounding() {
        let near_max = encoded_json(r#"{"source":9007199254740990.9,"page":1}"#);
        assert_eq!(
            decode_page_cursor(Some(&near_max)),
            Some(PageCursor {
                source: 9_007_199_254_740_991.0,
                page: 1.0
            })
        );
        let below_one = encoded_json(r#"{"source":0,"page":0.9999999999999999}"#);
        assert_eq!(decode_page_cursor(Some(&below_one)), None);
    }
}
