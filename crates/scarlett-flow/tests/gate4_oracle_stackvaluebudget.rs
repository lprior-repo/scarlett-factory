use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn evaluate_with_large_field(source: &str, field: &str) -> Result<Value, String> {
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    program.evaluate(&json!({"params": {"large": field}}))
}

fn repeated_list_argument(repetitions: usize) -> String {
    let items = std::iter::repeat("params.large")
        .take(repetitions)
        .collect::<Vec<_>>();
    items.join(", ")
}

#[test]
fn repeated_large_input_references_as_list_argument_are_rejected_boundedly() {
    let large = "x".repeat(32 * 1024);
    let result = evaluate_with_large_field(&format!("[{}]", repeated_list_argument(9)), &large);

    assert!(result.is_err());
}

#[test]
fn ignored_intermediate_list_still_accounts_for_repeated_large_inputs() {
    let large = "y".repeat(32 * 1024);
    let result =
        evaluate_with_large_field(&format!("len([{}])", repeated_list_argument(9)), &large);

    assert!(result.is_err());
}

#[test]
fn equality_of_large_input_values_remains_legal() {
    let large = "z".repeat(128 * 1024);

    assert_eq!(
        evaluate_with_large_field("params.large == params.large", &large),
        Ok(json!(true))
    );
    assert_eq!(
        evaluate_with_large_field("params.large == 'different'", &large),
        Ok(json!(false))
    );
}

#[test]
fn short_circuit_avoids_an_unreachable_large_list_argument() {
    let large = "q".repeat(32 * 1024);

    assert_eq!(
        evaluate_with_large_field(
            &format!("true || len([{}]) > 0", repeated_list_argument(9)),
            &large
        ),
        Ok(json!(true))
    );
}
