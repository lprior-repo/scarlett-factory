use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::json;

fn rejected(source: &str) -> bool {
    parse(source)
        .and_then(|expr| Program::compile(&expr).map(|_| ()))
        .is_err()
}

#[test]
fn unavailable_roots_are_rejected_before_dead_code_can_hide_them() {
    for root in ["github", "secrets", "runner", "job"] {
        assert!(
            rejected(&format!("false && {root}.status == 'ok'")),
            "{root}"
        );
    }
}

#[test]
fn github_and_loose_comparison_functions_are_rejected_at_load() {
    for function in [
        "startsWith('a', 'a')",
        "endsWith('a', 'a')",
        "format('{0}', 'a')",
        "hashFiles('**/*')",
        "fromJSON('1')",
        "toJSON(1)",
        "loose_equal(1, '1')",
        "loose_equals(1, '1')",
        "loose_compare(1, '1')",
    ] {
        assert!(rejected(&format!("true || {function}")), "{function}");
    }
}

#[test]
fn equality_is_exact_for_numbers_and_missing_strings() -> Result<(), String> {
    let context = json!({"input": {"text": "1", "number": 1}});
    for source in [
        "input.number == 1",
        "input.number != '1'",
        "input.text == '1'",
        "input.text != 1",
        "input.missing == null",
        "input.missing != ''",
    ] {
        let expression = parse(source).map_err(|error| error.to_string())?;
        let program = Program::compile(&expression).map_err(|error| error.to_string())?;
        assert_eq!(
            evaluate(&expression, &context),
            program.evaluate(&context),
            "{source}"
        );
    }
    for (source, expected) in [
        ("input.number == 1", true),
        ("input.number == '1'", false),
        ("input.missing == ''", false),
    ] {
        let expression = parse(source).map_err(|error| error.to_string())?;
        assert_eq!(
            evaluate(&expression, &context),
            Ok(json!(expected)),
            "{source}"
        );
    }
    Ok(())
}

#[test]
fn loose_aliases_are_rejected_at_load_even_when_short_circuited() {
    for source in [
        "false && eq(1, '1')",
        "true || ne(1, '1')",
        "false && loose_eq(1, '1')",
    ] {
        assert!(rejected(source), "{source}");
    }
}
