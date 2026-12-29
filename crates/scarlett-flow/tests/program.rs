use scarlett_flow::expr::{Expr, parse};
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn program(source: &str) -> Program {
    let expression = parse(source).unwrap_or_else(|error| panic!("parse {source:?}: {error}"));
    Program::compile(&expression).unwrap_or_else(|error| panic!("compile {source:?}: {error}"))
}

fn evaluate(source: &str, context: &Value) -> Result<Value, String> {
    program(source).evaluate(context)
}

#[test]
fn bytecode_arithmetic_has_expected_values() {
    let context = json!({});
    let cases = [
        ("1 + 2 * 3", json!(7)),
        ("(1 + 2) * 3", json!(9)),
        ("10 - 4 - 3", json!(3)),
        ("10 / 3", json!(3)),
        ("10 % 3", json!(1)),
        ("-(-8)", json!(8)),
        ("1.5 + 2.5", json!(4.0)),
    ];
    for (source, expected) in cases {
        assert_eq!(evaluate(source, &context), Ok(expected), "{source}");
    }
}

#[test]
fn bounded_generated_operands_produce_actual_results() {
    let context = json!({});
    for left in 0_i64..=12 {
        for right in 0_i64..=12 {
            let source = format!("{left} + {right}");
            assert_eq!(
                evaluate(&source, &context),
                Ok(json!(left + right)),
                "{source}"
            );
        }
    }
}

#[test]
fn nested_accesses_and_mixed_data_are_evaluated() {
    let context = json!({
        "inputs": {
            "items": [
                {"name": "alpha", "values": [4, 5]},
                {"name": "beta", "values": [6, 7]}
            ],
            "meta": {"enabled": true}
        },
        "params": {"suffix": "!"}
    });
    assert_eq!(
        evaluate(
            "inputs.items[1].values[0] + inputs.items[0].values[1]",
            &context
        ),
        Ok(json!(11))
    );
    assert_eq!(
        evaluate("inputs.items[0].name + params.suffix", &context),
        Ok(json!("alpha!"))
    );
    assert_eq!(
        evaluate(
            "{name: inputs.items[1].name, enabled: inputs.meta.enabled, values: [1, 2, 3]}",
            &context
        ),
        Ok(json!({"name": "beta", "enabled": true, "values": [1, 2, 3]}))
    );
}

#[test]
fn short_circuit_skips_failing_rhs() {
    let context = json!({});
    assert_eq!(evaluate("false && (1 / 0)", &context), Ok(json!(false)));
    assert_eq!(evaluate("true || (1 / 0)", &context), Ok(json!(true)));
    assert_eq!(evaluate("null || 7", &context), Ok(json!(true)));
    assert_eq!(evaluate("1 && 0", &context), Ok(json!(false)));
}

#[test]
fn symbolic_secret_references_remain_values() {
    let context = json!({
        "params": {
            "token": {"$secret": "**redacted**"},
            "nested": {"value": 11}
        }
    });
    assert_eq!(
        evaluate("params.token", &context),
        Ok(json!({"$secret": "**redacted**"}))
    );
    assert_eq!(evaluate("params.nested.value + 1", &context), Ok(json!(12)));
}

#[test]
fn missing_nested_values_are_null() {
    let context = json!({"inputs": {"present": {"value": 7}}});
    assert_eq!(evaluate("inputs.missing.deep", &context), Ok(Value::Null));
    assert_eq!(evaluate("!inputs.missing.deep", &context), Ok(json!(true)));
}

#[test]
fn compile_and_evaluation_errors_are_reported() {
    let unknown = Expr::Binary(
        "^".to_owned(),
        Box::new(Expr::Literal(json!(1))),
        Box::new(Expr::Literal(json!(2))),
    );
    assert!(Program::compile(&unknown).is_err());
    let context = json!({});
    assert!(evaluate("1 / 0", &context).is_err());
    assert!(evaluate("1 + true", &context).is_err());
    assert!(evaluate("9223372036854775807 + 1", &context).is_err());
    assert!(evaluate("inputs.items[-1]", &json!({"inputs": {"items": [1]}})).is_err());
}


const MAX_SERIALIZED_PAYLOAD: usize = 256 * 1024;

fn string_with_serialized_len(length: usize) -> String {
    assert!(length >= 2);
    let mut value = String::new();
    let mut remaining = length - 2;
    while remaining >= 2 {
        value.push('\n');
        remaining -= 2;
    }
    if remaining == 1 {
        value.push('a');
    }
    value
}

#[test]
fn expression_payload_exact_limit_materializes_escaped_default() {
    let value = string_with_serialized_len(MAX_SERIALIZED_PAYLOAD);
    let context = json!({"inputs": {"value": value}});
    assert_eq!(
        serde_json::to_vec(&context["inputs"]["value"]).map(|bytes| bytes.len()),
        Ok(MAX_SERIALIZED_PAYLOAD)
    );
    assert_eq!(
        evaluate("default(inputs.missing, inputs.value)", &context),
        Ok(context["inputs"]["value"].clone())
    );
}

#[test]
fn expression_payload_over_limit_returns_typed_error() {
    let value = string_with_serialized_len(MAX_SERIALIZED_PAYLOAD + 1);
    let context = json!({"inputs": {"value": value}});
    assert_eq!(
        serde_json::to_vec(&context["inputs"]["value"]).map(|bytes| bytes.len()),
        Ok(MAX_SERIALIZED_PAYLOAD + 1)
    );
    assert!(evaluate("default(inputs.missing, inputs.value)", &context).is_err());
}

#[test]
fn expression_default_short_circuits_oversized_fallback() {
    let value = string_with_serialized_len(MAX_SERIALIZED_PAYLOAD + 1);
    let context = json!({"inputs": {"value": "ready", "fallback": value}});
    assert_eq!(
        evaluate("default(inputs.value, inputs.fallback)", &context),
        Ok(json!("ready"))
    );
}
