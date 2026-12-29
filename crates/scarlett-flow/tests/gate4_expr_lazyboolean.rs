use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn direct(source: &str) -> Result<Value, String> {
    let expr = parse(source)?;
    evaluate(&expr, &json!({}))
}

fn compiled(source: &str) -> Result<Value, String> {
    let expr = parse(source)?;
    Program::compile(&expr)?.evaluate(&json!({}))
}

#[test]
fn lazy_boolean_operands_are_truthiness_converted() {
    for source in ["2 && 3", "'left' && [1]", "0 || 3", "null || 'right'"] {
        assert_eq!(direct(source), Ok(json!(true)), "{source}");
        assert_eq!(compiled(source), Ok(json!(true)), "{source}");
    }
    for source in ["0 && 3", "null && 'right'"] {
        assert_eq!(direct(source), Ok(json!(false)), "{source}");
        assert_eq!(compiled(source), Ok(json!(false)), "{source}");
    }
}

#[test]
fn empty_operands_are_falsey_for_lazy_boolean_results() {
    for source in ["'' && 3", "[] && 3", "'' || 3", "[] || 3"] {
        let expected = if source.ends_with("&& 3") {
            json!(false)
        } else {
            json!(true)
        };
        assert_eq!(direct(source), Ok(expected.clone()), "{source}");
        assert_eq!(compiled(source), Ok(expected), "{source}");
    }
}

#[test]
fn failing_rhs_is_skipped_only_when_the_outer_arm_is_dead() {
    let cases = [
        ("false && (1 / 0)", true),
        ("true || (1 < 'one')", true),
        ("true && (1 / 0)", false),
        ("false || (1 < 'one')", false),
    ];
    for (source, skipped) in cases {
        let direct_result = direct(source);
        let compiled_result = compiled(source);
        if skipped {
            let expected = if source.starts_with("false &&") {
                json!(false)
            } else {
                json!(true)
            };
            assert_eq!(direct_result, Ok(expected.clone()), "{source}");
            assert_eq!(compiled_result, Ok(expected), "{source}");
        } else {
            assert!(direct_result.is_err(), "{source}");
            assert!(compiled_result.is_err(), "{source}");
        }
    }
}

#[test]
fn nested_short_circuit_keeps_only_reachable_errors() {
    for source in [
        "true || (false && (1 / 0))",
        "false && (true || (1 < 'one'))",
    ] {
        let expected = if source.starts_with("true ||") {
            json!(true)
        } else {
            json!(false)
        };
        assert_eq!(direct(source), Ok(expected.clone()), "{source}");
        assert_eq!(compiled(source), Ok(expected), "{source}");
    }
    for source in [
        "false || (true && (1 / 0))",
        "true && (false || (1 < 'one'))",
    ] {
        assert!(direct(source).is_err(), "{source}");
        assert!(compiled(source).is_err(), "{source}");
    }
}

#[test]
fn chained_comparisons_are_not_silently_coerced() {
    for source in ["1 < 2 < 3", "'a' < 'b' < 'c'"] {
        assert!(direct(source).is_err(), "{source}");
        assert!(compiled(source).is_err(), "{source}");
    }
    assert_eq!(direct("1 < 2 == true"), Ok(json!(true)));
    assert_eq!(compiled("1 < 2 == true"), Ok(json!(true)));
}
