use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::json;

fn evaluate(source: &str) -> Result<serde_json::Value, String> {
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    program.evaluate(&json!({}))
}

#[test]
fn program_evaluates_escaped_surrogate_pair_as_one_scalar() {
    assert_eq!(
        evaluate(r#"concat("\uD83D\uDE00", "-\u0041")"#),
        Ok(json!("😀-A"))
    );
}

#[test]
fn program_evaluates_json_control_escapes_from_source() {
    assert_eq!(
        evaluate(r#""\b\f\n\r\t""#),
        Ok(json!("\u{0008}\u{000C}\n\r\t"))
    );
}

#[test]
fn invalid_surrogate_forms_are_rejected_from_source() {
    for source in [
        r#""\uD83D""#,
        r#""\uDE00""#,
        r#""\uD83D\u0041""#,
        r#""\uD83D\uDE""#,
        r#""\uD83""#,
    ] {
        assert!(
            evaluate(source).is_err(),
            "invalid escape accepted: {source}"
        );
    }
}

#[test]
fn raw_control_character_in_string_is_rejected() {
    assert!(evaluate("\"line\nfeed\"").is_err());
}
