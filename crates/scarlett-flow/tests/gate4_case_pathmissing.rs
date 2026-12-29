use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    program.evaluate(context)
}

#[test]
fn get_and_chained_access_keep_missing_nested_values_null() {
    let context = json!({
        "token": {
            "profile": {"items": [{"name": "Ada"}]}
        }
    });

    let cases = [
        ("get(token.profile, 'missing')", Value::Null),
        ("get(token.profile.missing, 'name')", Value::Null),
        ("get(token.profile.items, 0).missing.deep", Value::Null),
        ("token.profile.items[0].missing.deep", Value::Null),
        ("token.profile.missing.items[0]", Value::Null),
    ];
    for (source, expected) in cases {
        assert_eq!(eval(source, &context), Ok(expected), "{source}");
    }
}

#[test]
fn negative_and_out_of_range_indexes_do_not_select_an_item() {
    let context = json!({"token": {"items": ["zero", "one"]}});

    assert_eq!(eval("get(input.items, -1)", &context), Ok(Value::Null));
    assert_eq!(eval("get(input.items, 2)", &context), Ok(Value::Null));
    assert_eq!(eval("input.items[2]", &context), Ok(Value::Null));
    assert!(eval("input.items[-1]", &context).is_err());
}

#[test]
fn input_and_token_aliases_resolve_the_available_root() {
    let token_context = json!({"token": {"profile": {"name": "Ada"}}});
    assert_eq!(
        eval("input.profile.name", &token_context),
        eval("token.profile.name", &token_context)
    );

    let input_context = json!({"input": {"profile": {"name": "Grace"}}});
    assert_eq!(
        eval("input.profile.name", &input_context),
        eval("token.profile.name", &input_context)
    );
}

#[test]
fn missing_lookup_does_not_fabricate_map_entries() {
    let context = json!({"token": {"profile": {"name": "Ada"}}});

    assert_eq!(
        eval(
            "get(token.profile, 'missing') == null && !contains(token.profile, 'missing')",
            &context,
        ),
        Ok(json!(true))
    );
    assert_eq!(context, json!({"token": {"profile": {"name": "Ada"}}}));
}
