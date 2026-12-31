use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::{json, Value};

fn eval(source: &str) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, &json!({}))
}

#[test]
fn quoted_literals_keep_escaped_delimiters_and_multibyte_data() {
    assert_eq!(
        eval(r#"concat('l\'été }}', "d\" }} 🙂")"#),
        Ok(json!("l'été }}d\" }} 🙂"))
    );
}

#[test]
fn escaped_paths_remain_literal_string_data() {
    assert_eq!(
        eval(r#"concat('C:\\Users\\李\\file.txt', "https:\/\/example.test\/a")"#),
        Ok(json!("C:\\Users\\李\\file.txthttps://example.test/a"))
    );
}

#[test]
fn wrapped_expression_can_contain_escaped_closing_delimiters() -> Result<(), String> {
    let source = r#"${{ concat("left }} \"quoted\"", '右') }}"#;
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    assert_eq!(
        program.evaluate(&json!({})),
        Ok(json!("left }} \"quoted\"右"))
    );
    Ok(())
}

#[test]
fn unterminated_tokens_and_invalid_escapes_are_parse_errors() -> Result<(), String> {
    for source in [
        "'unterminated",
        r#""unterminated"#,
        "${{ 'missing wrapper'",
        r#"'bad\q'"#,
    ] {
        let error = match parse(source) {
            Ok(_) => return Err("malformed literal must be rejected".to_string()),
            Err(error) => error,
        };
        assert!(
            !error.is_empty(),
            "parse error should explain the malformed token"
        );
    }
    Ok(())
}

#[test]
fn unsupported_literal_syntax_is_rejected() {
    for source in ["`backticks`", "true ? 'yes' : 'no'", "'ok' 'extra'"] {
        assert!(
            parse(source).is_err(),
            "unsupported syntax must not be accepted: {source}"
        );
    }
}

#[test]
fn unicode_escapes_and_numeric_tokens_evaluate_exactly() {
    assert_eq!(
        eval(r#"concat("\u0041", "\uD83D\uDE00")"#),
        Ok(json!("A😀"))
    );
    assert_eq!(eval("1+2"), Ok(json!(3)));
    assert_eq!(eval("1e-2+3"), Ok(json!(3.01)));
}
