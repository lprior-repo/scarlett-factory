use scarlett_flow::expr::parse;

fn nest(prefix: &str, suffix: &str, leaf: &str, count: usize) -> String {
    format!("{}{}{}", prefix.repeat(count), leaf, suffix.repeat(count))
}

#[test]
fn unary_chain_accepts_limit_and_rejects_one_more() {
    assert!(parse(&nest("!", "", "false", 256)).is_ok());
    assert!(parse(&nest("!", "", "false", 257)).is_err());
}

#[test]
fn grouping_chain_accepts_limit_and_rejects_one_more() {
    assert!(parse(&nest("(", ")", "false", 256)).is_ok());
    assert!(parse(&nest("(", ")", "false", 257)).is_err());
}

#[test]
fn nested_index_expressions_are_bounded() {
    let shallow = (0..256).fold("input".to_owned(), |expression, _| {
        format!("input[{expression}]", expression = expression)
    });
    let deep = (0..257).fold("input".to_owned(), |expression, _| {
        format!("input[{expression}]", expression = expression)
    });
    assert!(parse(&shallow).is_ok());
    assert!(parse(&deep).is_err());
}

#[test]
fn nested_calls_are_bounded() {
    assert!(parse(&nest("not(", ")", "false", 256)).is_ok());
    assert!(parse(&nest("not(", ")", "false", 257)).is_err());
}

#[test]
fn unknown_names_are_rejected_in_dead_branches() {
    assert!(parse("false && missing_name").is_err());
    assert!(parse("true || missing_name").is_err());
    assert!(parse("false && missing_function(true)").is_err());
}

#[test]
fn valid_near_bound_expressions_remain_parseable() {
    assert!(parse("input[0].field").is_ok());
    assert!(parse("not(input[0]) && !false").is_ok());
    assert!(parse("default(input.missing, item)").is_ok());
}
