use scarlett_flow::expr::{evaluate, parse};
use serde_json::{Value, json};

fn eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

#[test]
fn arithmetic_cases_keep_exact_values_and_reject_nonfinite_results() {
    let cases = [
        ("2 + 3 * 4", json!(14)),
        ("(2 + 3) * 4", json!(20)),
        ("7 - 10", json!(-3)),
        ("6 * -4", json!(-24)),
        ("7 / 2", json!(3)),
        ("7.0 / 2", json!(3.5)),
        ("17 % 5", json!(2)),
        ("-3.5 + 1.25", json!(-2.25)),
    ];
    for (source, expected) in cases {
        assert_eq!(eval(source, &json!({})), Ok(expected), "{source}");
    }
    assert!(eval("1e308 * 1e308", &json!({})).is_err());
    assert!(eval("1e308 / 1e-308", &json!({})).is_err());
}

#[test]
fn comparison_cases_are_data_driven_for_numbers_and_text() {
    let cases = [
        ("1 < 2", true),
        ("2 <= 2", true),
        ("3 > 2", true),
        ("3 >= 4", false),
        ("1.25 < 1.3", true),
        ("'alpha' < 'beta'", true),
        ("'same' <= 'same'", true),
        ("'z' > 'a'", true),
        ("'z' >= 'zz'", false),
    ];
    for (source, expected) in cases {
        assert_eq!(eval(source, &json!({})), Ok(json!(expected)), "{source}");
    }
}

#[test]
fn empty_values_are_falsey_and_nonempty_values_are_truthy() {
    let cases = [
        ("null", false),
        ("false", false),
        ("0", false),
        ("''", false),
        ("[]", false),
        ("{}", false),
        ("1", true),
        ("'x'", true),
        ("[1]", true),
        ("{x: 1}", true),
    ];
    for (source, expected) in cases {
        assert_eq!(
            eval(format!("!({source})").as_str(), &json!({})),
            Ok(json!(!expected)),
            "{source}"
        );
    }
}

#[test]
fn input_alias_and_missing_nested_values_are_null() {
    let context = json!({"token": {"profile": {"name": "Ada"}}});
    assert_eq!(eval("input.profile.name", &context), Ok(json!("Ada")));
    assert_eq!(eval("token.profile.name", &context), Ok(json!("Ada")));
    assert_eq!(
        eval("input.profile.missing.deep", &context),
        Ok(Value::Null)
    );
    assert_eq!(eval("input.missing.deep", &context), Ok(Value::Null));
    assert_eq!(eval("!input.missing.deep", &context), Ok(json!(true)));
}

#[test]
fn short_circuit_does_not_evaluate_the_unselected_branch() {
    let context = json!({});
    assert_eq!(eval("false && (1 / 0)", &context), Ok(json!(false)));
    assert_eq!(eval("true || (1 / 0)", &context), Ok(json!(true)));
}

#[test]
fn relational_comparisons_reject_mixed_value_types() {
    for source in [
        "1 < '1'",
        "1 <= '1'",
        "1 > '1'",
        "1 >= '1'",
        "'1' < 1",
        "'1' <= 1",
        "'1' > 1",
        "'1' >= 1",
        "true < false",
        "[] < []",
        "{} < {}",
    ] {
        assert!(eval(source, &json!({})).is_err(), "{source}");
    }
}
