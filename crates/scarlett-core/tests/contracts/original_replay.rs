use scarlett_core::contracts::{
    factory::{
        SessionActivity, feed_topic, is_person_session_branch, older_github_work_item_branch,
        merge_request_number_from_branch, pull_request_number_from_branch,
    },
    is_eu_region, task_key_of,
};
use serde_json::{Value, json};

fn wire_optional<T>(value: Option<T>) -> Value
where
    Value: From<T>,
{
    value.map_or_else(|| json!({"$undefined": true}), Value::from)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn invoke(name: &str, args: &[Value]) -> Option<Value> {
    let first = args.first();
    let text = first.and_then(Value::as_str);
    let value = match name {
        "isEuRegion" => json!(is_eu_region(text)),
        "taskKeyOf" => json!(task_key_of(text?)),
        "feedTopic" => json!(feed_topic(text?, args.get(1)?.as_str()?)),
        "sessionRowStatus" => {
            let input = first.filter(|value| !value.is_null())?;
            let flags = SessionActivity {
                attention: truthy(&input["attention"]),
                initializing: truthy(&input["initializing"]),
                running: truthy(&input["running"]),
            };
            wire_optional(flags.status().map(|status| status.as_str()))
        }
        "legacyGithubWorkItemBranch" => wire_optional(older_github_work_item_branch(text?)),
        "pullRequestNumberFromBranch" => wire_optional(pull_request_number_from_branch(text?)),
        "mergeRequestNumberFromBranch" => wire_optional(merge_request_number_from_branch(text?)),
        "isPersonSessionBranch" => json!(is_person_session_branch(text?)),
        _ => return None,
    };
    Some(value)
}

#[test]
fn native_contracts_replay_rust_anything_original_results() -> Result<(), Box<dyn std::error::Error>>
{
    let counts = include_str!("fixtures/cases.jsonl")
        .lines()
        .enumerate()
        .try_fold(
            (0, 0),
            |(matched, unrepresentable), (index, line)| -> Result<_, Box<dyn std::error::Error>> {
                let case: Value = serde_json::from_str(line)?;
                let name = case["fn"].as_str().ok_or("no function name")?;
                let args = case["args"]
                    .as_array()
                    .ok_or("arguments are not an array")?;
                let actual = invoke(name, args);
                if let Some(expected) = case.get("ok") {
                    assert_eq!(
                        actual.as_ref(),
                        Some(expected),
                        "fixture {}: {name} {args:?}",
                        index + 1
                    );
                    Ok((matched + 1, unrepresentable))
                } else {
                    assert_eq!(case["error_type"], "TypeError", "fixture {}", index + 1);
                    assert!(matches!(
                        name,
                        "sessionRowStatus"
                    ));
                    assert!(actual.is_none(), "fixture {}: {name} {args:?}", index + 1);
                    Ok((matched, unrepresentable + 1))
                }
            },
        )?;
    assert_eq!(counts, (1_653, 1));
    Ok(())
}
