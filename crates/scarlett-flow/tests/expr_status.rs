use scarlett_flow::expr::{evaluate, parse};
use serde_json::{Value, json};

fn eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

#[test]
fn status_predicates_match_only_their_declared_statuses() {
    let cases = [
        ("success", [true, false, false, false, true, false, false]),
        (
            "partial_success",
            [true, false, false, true, false, false, false],
        ),
        ("failure", [false, true, false, false, false, false, false]),
        ("skipped", [false, false, true, false, false, false, false]),
        (
            "cancelled",
            [false, false, false, false, false, true, false],
        ),
        (
            "timed_out",
            [false, false, false, false, false, false, true],
        ),
    ];
    let predicates = [
        "success()",
        "failure()",
        "skipped()",
        "partial_success()",
        "full_success()",
        "cancelled()",
        "timed_out()",
    ];

    for (status, expected) in cases {
        let context = json!({"status": status});
        for (predicate, expected) in predicates.into_iter().zip(expected) {
            assert_eq!(
                eval(predicate, &context),
                Ok(json!(expected)),
                "{status}: {predicate}"
            );
        }
    }
}

#[test]
fn status_predicates_do_not_coerce_context_values() {
    for status in [Value::Null, json!(true), json!(1), json!("SUCCESS")] {
        let context = json!({"status": status});
        for predicate in [
            "success()",
            "failure()",
            "skipped()",
            "partial_success()",
            "full_success()",
            "cancelled()",
            "timed_out()",
        ] {
            assert_eq!(eval(predicate, &context), Ok(json!(false)), "{predicate}");
        }
    }
}

#[test]
fn status_predicates_compose_with_lazy_boolean_operators() {
    for status in [
        "success",
        "partial_success",
        "failure",
        "skipped",
        "cancelled",
        "timed_out",
    ] {
        let context = json!({"status": status});
        assert_eq!(eval("false && (1 / 0)", &context), Ok(json!(false)));
        assert_eq!(eval("true || (1 / 0)", &context), Ok(json!(true)));
        assert_eq!(eval("false && timed_out()", &context), Ok(json!(false)));
        assert_eq!(eval("true || failure()", &context), Ok(json!(true)));
    }
}
