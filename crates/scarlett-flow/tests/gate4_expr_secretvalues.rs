use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::json;

#[test]
fn secret_references_stay_opaque_through_paths_arrays_and_objects() {
    let context = json!({
        "params": {
            "credential": {"$secret": "**redacted**"},
            "config": {
                "credentials": [
                    {"token": {"$secret": "**redacted**"}}
                ]
            }
        }
    });
    let expression = parse(
        "{direct: params.credential, nested: params.config.credentials[0].token, all: [params.credential, params.config.credentials[0].token]}",
    )
    .map_err(|error| error.to_string());
    let expression = match expression {
        Ok(expression) => expression,
        Err(error) => panic!("parse failed: {error}"),
    };
    assert_eq!(
        evaluate(&expression, &context),
        Ok(json!({
            "direct": {"$secret": "**redacted**"},
            "nested": {"$secret": "**redacted**"},
            "all": [
                {"$secret": "**redacted**"},
                {"$secret": "**redacted**"}
            ]
        }))
    );
}

#[test]
fn compiled_program_does_not_interpolate_environment_values() {
    let context = json!({
        "env": {
            "API_TOKEN": {"$secret": "**redacted**"},
            "LITERAL": "${SYNTHETIC_ENV_MARKER}"
        }
    });
    let expression = match parse("{token: env.API_TOKEN, literal: env.LITERAL}") {
        Ok(expression) => expression,
        Err(error) => panic!("parse failed: {error}"),
    };
    let program = match Program::compile(&expression) {
        Ok(program) => program,
        Err(error) => panic!("compile failed: {error}"),
    };
    let expected = json!({
        "token": {"$secret": "**redacted**"},
        "literal": "${SYNTHETIC_ENV_MARKER}"
    });
    assert_eq!(
        program.evaluate(&context),
        Ok(json!({
            "token": {"$secret": "**redacted**"},
            "literal": "${SYNTHETIC_ENV_MARKER}"
        }))
    );
    assert_eq!(program.evaluate(&context).as_ref(), Ok(&expected));
    assert_eq!(
        context["env"]["API_TOKEN"],
        json!({"$secret": "**redacted**"})
    );
    assert_eq!(context["env"]["LITERAL"], "${SYNTHETIC_ENV_MARKER}");
}

#[test]
fn repeated_expression_evaluation_preserves_secret_reference_context() {
    let context = json!({
        "params": {
            "config": {
                "items": [
                    {"value": {"$secret": "**redacted**"}}
                ]
            }
        }
    });
    let expression = match parse("[params.config.items[0].value, params.config.items[0].value]") {
        Ok(expression) => expression,
        Err(error) => panic!("parse failed: {error}"),
    };
    let expected = json!([
        {"$secret": "**redacted**"},
        {"$secret": "**redacted**"}
    ]);
    assert_eq!(
        evaluate(&expression, &context),
        Ok(json!([
            {"$secret": "**redacted**"},
            {"$secret": "**redacted**"}
        ]))
    );
    assert_eq!(evaluate(&expression, &context).as_ref(), Ok(&expected));
    assert_eq!(
        context,
        json!({
            "params": {
                "config": {
                    "items": [
                        {"value": {"$secret": "**redacted**"}}
                    ]
                }
            }
        })
    );
}
