use serde_json::Value;

use super::{decode_cursor, decode_cursor_query, github};

fn base64url(text: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
}

#[test]
fn repeated_valid_cursor_parameters_are_rejected() {
    let first = base64url(r#"{"github":"cursor"}"#);
    let second = base64url(r#"{"github":"other"}"#);
    assert_eq!(
        decode_cursor(Some(&first))
            .unwrap()
            .get("github")
            .map(String::as_str),
        Some("cursor")
    );
    assert_eq!(
        decode_cursor(Some(&second))
            .unwrap()
            .get("github")
            .map(String::as_str),
        Some("other")
    );

    let query = format!("cursor={first}&cursor={second}");
    assert!(matches!(
        decode_cursor_query(&query),
        Err(super::ListedError::Cursor)
    ));
}

#[test]
fn github_page_number_follows_parse_int() {
    assert_eq!(github::requested_page(None), 1);
    assert_eq!(github::requested_page(Some("2")), 2);
    assert_eq!(github::requested_page(Some("0")), 1);
    assert_eq!(github::requested_page(Some("1.9")), 1);
    assert_eq!(github::requested_page(Some("abc")), 1);
    assert_eq!(github::requested_page(Some("9007199254740993")), 1);
    assert_eq!(github::requested_page(Some("18446744073709551618")), 1);
    assert_eq!(github::requested_page(Some("-9223372036854775808")), 1);
    assert_eq!(github::requested_page(Some(" 3 ")), 3);
}
