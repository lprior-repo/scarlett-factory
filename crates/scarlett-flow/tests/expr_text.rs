use scarlett_flow::expr::{evaluate, parse};
use serde_json::{Value, json};

fn eval(source: &str) -> Result<Value, String> {
    eval_with_context(source, &json!({}))
}

fn eval_with_context(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

#[test]
fn concat_preserves_utf8_and_accepts_empty_text() {
    assert_eq!(eval("concat('hé', '🙂')"), Ok(json!("hé🙂")));
    assert_eq!(eval("concat('', 'text')"), Ok(json!("text")));
    assert_eq!(eval("concat('text', '')"), Ok(json!("text")));
}

#[test]
fn split_uses_utf8_boundaries_and_empty_delimiter() {
    assert_eq!(eval("split('aé🙂', '')"), Ok(json!(["a", "é", "🙂"])));
    assert_eq!(eval("split('hé-hé', 'é-')"), Ok(json!(["h", "hé"])));
    assert_eq!(eval("split('', '')"), Ok(json!([])));
}

#[test]
fn contains_handles_utf8_and_empty_needles() {
    assert_eq!(eval("contains('café🙂', 'fé🙂')"), Ok(json!(true)));
    assert_eq!(eval("contains('café🙂', '')"), Ok(json!(true)));
    assert_eq!(eval("contains('café🙂', '🙂x')"), Ok(json!(false)));
}

#[test]
fn index_of_searches_utf8_lists_and_rejects_string_inputs() {
    assert_eq!(eval("index_of(['a', 'é', '🙂'], '🙂')"), Ok(json!(2)));
    assert_eq!(
        eval("index_of(['a', 'é', '🙂'], 'missing')"),
        Ok(Value::Null)
    );
    assert!(eval("index_of('aé🙂', '🙂')").is_err());
    assert!(eval("index_of(['a', 'é'], 'é')").is_ok());
}

#[test]
fn normalize_label_keeps_unicode_alphanumeric_text_and_collapses_separators() {
    assert_eq!(
        eval("normalize_label('  Héllö  世界 / 🙂 Ready!  ')"),
        Ok(json!("héllö_世界_ready"))
    );
    assert_eq!(eval("normalize_label('___🙂___')"), Ok(json!("")));
    assert_eq!(eval("normalize_label('')"), Ok(json!("")));
}

#[test]
fn matches_accepts_utf8_text_and_empty_pattern() {
    assert_eq!(eval("matches('café🙂', 'fé🙂$')"), Ok(json!(true)));
    assert_eq!(eval("matches('café🙂', '')"), Ok(json!(true)));
    assert_eq!(eval("matches('café🙂', 'x+')"), Ok(json!(false)));
}

#[test]
fn matches_returns_error_for_invalid_regex() {
    let error = eval("matches('text', '[')").expect_err("invalid regex must fail evaluation");
    assert!(error.starts_with("invalid pattern:"));
}

#[test]
fn joined_dynamic_strings_reject_oversized_intermediate_with_escaped_content() {
    let escaped = r#"\"#;
    let a = escaped.repeat(65_536);
    let b = format!("{escaped}x").repeat(65_536);
    assert_eq!(a.len(), 131_072);
    assert_eq!(b.len(), 196_608);
    assert!(a.len() <= 256 * 1024);
    assert!(b.len() <= 256 * 1024);

    let context = json!({"input": {"a": a, "b": b}});
    assert_eq!(
        eval_with_context("len(input.a + input.b)", &context),
        Err("string result exceeds byte limit".to_owned())
    );
}

#[test]
fn joined_dynamic_strings_accept_exactly_256_kibibytes_including_quotes() {
    let a = format!("{}\"", "a".repeat(131_071));
    let quote = r#"""#;
    let b = format!("{}{}", "b".repeat(131_071), quote);
    assert_eq!(a.len() + b.len(), 256 * 1024);
    assert!(a.len() <= 256 * 1024);
    assert!(b.len() <= 256 * 1024);

    let context = json!({"input": {"a": a, "b": b}});
    assert_eq!(
        eval_with_context("len(input.a + input.b)", &context),
        Ok(json!(256 * 1024))
    );
}
