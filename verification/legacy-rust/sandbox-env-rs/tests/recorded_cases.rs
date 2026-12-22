use sandbox_env_rs::js;
use sandbox_env_rs::port::{applied_sandbox_env, mask_sandbox_env_values};
use serde_json::Value;

fn environment_value(value: &Value) -> Value {
    if value.get("$undefined").is_some() {
        js::undefined()
    } else {
        value.clone()
    }
}

#[test]
fn recorded_original_cases_match_native_behavior() {
    let mut count = 0;
    for (line_number, line) in include_str!("../cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line).expect("valid recorded JSON line");
        let function = case["fn"].as_str().expect("recorded function name");
        let args = case["args"].as_array().expect("recorded argument list");
        let actual = match function {
            "appliedSandboxEnv" => {
                assert_eq!(args.len(), 1, "case {line_number}");
                applied_sandbox_env(args[0].clone())
            }
            "maskSandboxEnvValues" => {
                assert_eq!(args.len(), 2, "case {line_number}");
                let text = args[0].as_str().expect("recorded input text").to_owned();
                mask_sandbox_env_values(text, Some(environment_value(&args[1]))).map(Value::String)
            }
            other => panic!("unknown recorded function: {other}"),
        };

        if let Some(expected) = case.get("ok") {
            assert_eq!(actual, Ok(expected.clone()), "case {line_number}");
            assert!(case.get("error").is_none(), "case {line_number}");
        } else {
            assert_eq!(case["error_type"], "TypeError", "case {line_number}");
            let expected = case["error"].as_str().expect("recorded error message");
            let actual = actual.expect_err("recorded case should fail");
            assert_eq!(
                actual.strip_prefix("TypeError: "),
                Some(expected),
                "case {line_number}"
            );
        }
        count += 1;
    }
    assert_eq!(count, 228);
}
