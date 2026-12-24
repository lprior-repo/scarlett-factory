use sandbox_env_rs::js;
use sandbox_env_rs::port::{applied_sandbox_env, mask_sandbox_env_values};
use serde_json::{Value, json};

#[test]
fn applied_sandbox_env_returns_empty_record_for_every_recorded_input() {
    let recorded = [
        json!(true),
        json!({}),
        Value::Null,
        json!({"a": "b"}),
        json!({"a": {"b": "c"}}),
        json!([]),
        json!("x"),
        json!(0),
        json!(["a", 1]),
        json!({"2": 4, "10": 3, "zebra": 1, "apple": 2, "\u{e9}": 5, "Apple": 6}),
        json!({"n": 9_007_199_254_740_992i64, "f": 1e21, "t": 0.1, "neg": -7}),
        json!([3, 1, 2]),
    ];
    for sandbox in recorded {
        assert_eq!(applied_sandbox_env(sandbox), Ok(json!({})));
    }
}

#[test]
fn mask_replaces_recorded_values_longest_first() {
    assert_eq!(
        mask_sandbox_env_values("ab".into(), Some(json!({"nav": "a..b", "a": "ab"}))),
        Ok("***".into())
    );
    assert_eq!(
        mask_sandbox_env_values(
            "hello".into(),
            Some(json!({"home": "./x/**/*.json", "unï": "hello"}))
        ),
        Ok("***".into())
    );
    assert_eq!(
        mask_sandbox_env_values("a.b.c".into(), Some(json!({"a": "b"}))),
        Ok("a.***.c".into())
    );
}

#[test]
fn mask_string_env_yields_one_pattern_per_character() {
    assert_eq!(
        mask_sandbox_env_values("tab\tseparated".into(), Some(Value::String("te".into()))),
        Ok("***ab\ts***para******d".into())
    );
}

#[test]
fn mask_non_string_values_throw_a_type_error() {
    let expected = Err("TypeError: value.trim is not a function".to_string());
    assert_eq!(
        mask_sandbox_env_values("ab".into(), Some(json!({"a": {"b": "c"}}))),
        expected
    );
    assert_eq!(
        mask_sandbox_env_values("src/a/b.ts".into(), Some(json!(["a", 1]))),
        expected
    );
}

#[test]
fn mask_passes_through_falsy_and_empty_env() {
    let text = "src/a/b.ts";
    assert_eq!(mask_sandbox_env_values(text.into(), None), Ok(text.into()));
    assert_eq!(
        mask_sandbox_env_values(text.into(), Some(js::undefined())),
        Ok(text.into())
    );
    assert_eq!(
        mask_sandbox_env_values(text.into(), Some(json!(0))),
        Ok(text.into())
    );
    assert_eq!(
        mask_sandbox_env_values(text.into(), Some(Value::Bool(false))),
        Ok(text.into())
    );
    assert_eq!(
        mask_sandbox_env_values(text.into(), Some(Value::String(String::new()))),
        Ok(text.into())
    );
    assert_eq!(
        mask_sandbox_env_values(text.into(), Some(json!({}))),
        Ok(text.into())
    );
}

#[test]
fn mask_keeps_recorded_passthrough_shapes() {
    assert_eq!(
        mask_sandbox_env_values("  padded  ".into(), Some(json!({"$undefined": true}))),
        Ok("  padded  ".into())
    );
    assert_eq!(
        mask_sandbox_env_values(
            "emoji \u{1f44d}\u{1f3fd} mix".into(),
            Some(json!({"10": "  padded  ", "nav": "\u{130}stanbul", "a.b": "a.b.c"}))
        ),
        Ok("emoji \u{1f44d}\u{1f3fd} mix".into())
    );
    assert_eq!(
        mask_sandbox_env_values(
            "{name} has {count} items".into(),
            Some(json!({"2": "a:b:c", "home": "ns:key.patha:b:c"}))
        ),
        Ok("{name} has {count} items".into())
    );
    assert_eq!(
        mask_sandbox_env_values(
            "hello".into(),
            Some(json!({"10": "a\u{1f600}b\u{1f600}c", "home": ""}))
        ),
        Ok("hello".into())
    );
}

#[test]
fn mask_trims_leading_bom_like_javascript() {
    assert_eq!(
        mask_sandbox_env_values("bom".into(), Some(json!({"a": "\u{feff}bom"}))),
        Ok("***".into())
    );
}
