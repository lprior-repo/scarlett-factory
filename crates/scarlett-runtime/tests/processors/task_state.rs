use scarlett_runtime::processors::js::{length_prefixed, number_to_string};
use serde_json::json;

#[test]
fn cache_key_counts_utf16_units_not_bytes() -> Result<(), String> {
    assert_eq!(
        length_prefixed(Some(&json!("\u{1F600}"))).map_err(|error| error.0.to_owned())?,
        "2:\u{1F600}"
    );
    Ok(())
}

#[test]
fn js_number_strings_match_number_to_string() {
    assert_eq!(number_to_string(7.0), "7");
    assert_eq!(number_to_string(-0.0), "0");
    assert_eq!(number_to_string(1.5), "1.5");
    assert_eq!(number_to_string(0.000001), "0.000001");
    assert_eq!(number_to_string(1e-7), "1e-7");
    assert_eq!(number_to_string(1e21), "1e+21");
    assert_eq!(
        number_to_string(123456789012345680000.0),
        "123456789012345680000"
    );
}
