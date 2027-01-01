use scarlett_flow::expr::{evaluate, parse};
use serde_json::{Value, json};

fn eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

#[test]
fn truthiness_and_short_circuit_are_strict() {
    let context = json!({});
    assert_eq!(eval("!null", &context), Ok(json!(true)));
    assert_eq!(eval("!false", &context), Ok(json!(true)));
    assert_eq!(eval("!0", &context), Ok(json!(true)));
    assert_eq!(eval("!''", &context), Ok(json!(true)));
    assert_eq!(eval("false && (1 / 0)", &context), Ok(json!(false)));
    assert_eq!(eval("true || (1 / 0)", &context), Ok(json!(true)));
}

#[test]
fn equality_does_not_coerce_values() {
    let context = json!({});
    assert_eq!(eval("1 == '1'", &context), Ok(json!(false)));
    assert_eq!(eval("false == 0", &context), Ok(json!(false)));
    assert_eq!(eval("null == 0", &context), Ok(json!(false)));
    assert_eq!(eval("1 != '1'", &context), Ok(json!(true)));
    assert_eq!(eval("1 < 2", &context), Ok(json!(true)));
    assert_eq!(eval("'a' < 'b'", &context), Ok(json!(true)));
    assert!(eval("1 < '2'", &context).is_err());
}

#[test]
fn nested_missing_fields_are_null_and_falsey() {
    let context = json!({"inputs": {"present": {"value": 7}}});
    assert_eq!(eval("inputs.missing.deep", &context), Ok(Value::Null));
    assert_eq!(eval("inputs.present.missing", &context), Ok(Value::Null));
    assert_eq!(eval("!inputs.missing.deep", &context), Ok(json!(true)));
}

#[test]
fn strict_function_arity_and_argument_order_are_enforced() {
    let context = json!({});
    assert!(parse("len() ").is_err());
    assert!(parse("len('a', 'b')").is_err());
    assert!(parse("contains('abc')").is_err());
    assert!(parse("default(null)").is_err());
    assert!(parse("get({})").is_err());
    assert!(parse("concat('a')").is_err());
    assert!(parse("concat('a', 'b', 'c')").is_err());
    assert_eq!(eval("concat('ab', 'cd')", &context), Ok(json!("abcd")));
    assert_eq!(eval("concat([1], [2])", &context), Ok(json!([1, 2])));
    assert_eq!(eval("split('a,b', ',')", &context), Ok(json!(["a", "b"])));
    assert_eq!(eval("index_of(['a', 'b'], 'b')", &context), Ok(json!(1)));
    assert_eq!(
        eval("default(null, 'fallback')", &context),
        Ok(json!("fallback"))
    );
}

#[test]
fn ordering_functions_have_stable_results() {
    let context = json!({
        "inputs": {
            "items": [
                {"name": "beta", "rank": 2},
                {"name": "alpha", "rank": 1}
            ]
        }
    });
    assert!(parse("items").is_err());
    assert_eq!(
        eval("pluck(inputs.items, 'name')", &context),
        Ok(json!(["beta", "alpha"]))
    );
    assert_eq!(
        eval("sort_by_key(inputs.items, 'rank')", &context),
        Ok(json!([
            {"name": "alpha", "rank": 1},
            {"name": "beta", "rank": 2}
        ]))
    );
    assert_eq!(
        eval("normalize_label(' Build  Ready ')", &context),
        Ok(json!("build_ready"))
    );
    assert_eq!(
        eval("normalize_label('hi--Today / YES!')", &context),
        Ok(json!("hi_today_yes"))
    );
    assert_eq!(
        eval("normalize_label(' _a_ b_ ')", &context),
        Ok(json!("a_b"))
    );
    assert_eq!(eval("len('hé🙂')", &context), Ok(json!(3)));
}

#[test]
fn generation_and_cleanup_context_names_are_available() {
    let context = json!({
        "generation": 2,
        "attempt": 1,
        "scope_cancelled": true,
        "node": "cleanup"
    });
    assert_eq!(
        eval("generation < 3 && attempt == 1", &context),
        Ok(json!(true))
    );
    assert_eq!(
        eval("scope_cancelled && node == 'cleanup'", &context),
        Ok(json!(true))
    );
    assert!(parse("generationn").is_err());
}

#[test]
fn secret_references_remain_inert_references() {
    let context = json!({
        "params": {
            "token": {"$secret": "**redacted**"}
        }
    });
    assert_eq!(
        eval("params.token", &context),
        Ok(json!({"$secret": "**redacted**"}))
    );
    assert_eq!(
        eval("default(params.missing, params.token)", &context),
        Ok(json!({"$secret": "**redacted**"}))
    );
}

#[test]
fn nesting_limit_rejects_deep_expressions_but_accepts_boundary_near_case() {
    let allowed = (0..256).fold("0".to_owned(), |expression, _| format!("({expression})"));
    assert!(parse(&allowed).is_ok());
    let deep = (0..257).fold("0".to_owned(), |expression, _| format!("({expression})"));
    assert!(parse(&deep).is_err());
}

#[test]
fn division_by_zero_is_an_evaluation_error() {
    let context = json!({});
    assert!(eval("1 / 0", &context).is_err());
    assert!(eval("10 % 0", &context).is_err());
    assert_eq!(eval("10 / 2", &context), Ok(json!(5)));
}

#[test]
fn valid_near_cases_preserve_literal_and_field_values() {
    let context = json!({
        "inputs": {"items": [1, 2], "empty": [], "object": {}},
        "token": "**redacted**"
    });
    assert!(parse("items").is_err());
    assert!(parse("empty").is_err());
    assert!(parse("object").is_err());
    assert_eq!(eval("token", &context), Ok(json!("**redacted**")));
    assert_eq!(eval("input", &json!({"input": 4})), Ok(json!(4)));
    assert_eq!(eval("inputs.items[1]", &context), Ok(json!(2)));
    assert_eq!(eval("inputs.empty", &context), Ok(json!([])));
    assert_eq!(eval("inputs.object", &context), Ok(json!({})));
    assert_eq!(eval("'a' + 2", &context), Ok(json!("a2")));
    assert_eq!(eval("2 + 3", &context), Ok(json!(5)));
}

#[test]
fn prefix_not_negates_truthiness() {
    let context = json!({"input": {"flag": true}});
    assert_eq!(eval("not true", &context), Ok(json!(false)));
    assert_eq!(eval("not false", &context), Ok(json!(true)));
    assert_eq!(eval("not input.flag", &context), Ok(json!(false)));
    assert_eq!(
        eval("not input.flag", &json!({"input": {"flag": false}})),
        Ok(json!(true))
    );
    assert_eq!(eval("not (1 == 2)", &context), Ok(json!(true)));
    assert_eq!(eval("not(1 == 1)", &context), Ok(json!(false)));
    assert_eq!(eval("not true == false", &context), Ok(json!(true)));
}

#[test]
fn in_operator_checks_membership_and_substrings() {
    let context = json!({});
    assert_eq!(eval("2 in [1, 2]", &context), Ok(json!(true)));
    assert_eq!(eval("3 in [1, 2]", &context), Ok(json!(false)));
    assert_eq!(eval("'b' in ['a', 'b']", &context), Ok(json!(true)));
    assert_eq!(eval("1 in ['1']", &context), Ok(json!(false)));
    assert_eq!(eval("'an' in 'banana'", &context), Ok(json!(true)));
    assert_eq!(eval("'x' in 'banana'", &context), Ok(json!(false)));
    assert_eq!(eval("'k' in {'k': 1}", &context), Ok(json!(true)));
    assert_eq!(eval("'z' in {'k': 1}", &context), Ok(json!(false)));
    assert!(eval("1 in 'banana'", &context).is_err());
    assert!(eval("1 in 42", &context).is_err());
    assert_eq!(eval("'a' in ['a'] && true", &context), Ok(json!(true)));
}
