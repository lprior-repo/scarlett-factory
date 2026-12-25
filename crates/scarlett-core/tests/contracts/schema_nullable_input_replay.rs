use scarlett_core::contracts::schema_nullable_input::{
    NullableInputValue, transform_null_to_undefined,
};
use serde_json::Value;

fn undefined_paths(value: &NullableInputValue, path: &str, output: &mut Vec<String>) {
    match value {
        NullableInputValue::Undefined => output.push(path.to_owned()),
        NullableInputValue::Json(_) => {}
        NullableInputValue::Array(items) => items.iter().enumerate().for_each(|(index, item)| {
            undefined_paths(item, &format!("{path}[{index}]"), output);
        }),
        NullableInputValue::Object(entries) => entries.iter().for_each(|(key, item)| {
            let child_path = format!("{path}.{key}");
            undefined_paths(item, &child_path, output);
        }),
    }
}

#[test]
fn schema_nullable_input_replays_pinned_transform() -> Result<(), Box<dyn std::error::Error>> {
    let count = include_str!("fixtures/schema_nullable_input.jsonl")
        .lines()
        .enumerate()
        .try_fold(
            0,
            |count, (index, line)| -> Result<_, Box<dyn std::error::Error>> {
                let case: Value = serde_json::from_str(line)?;
                let value = case.get("value").ok_or("missing value")?;
                let schema = case.get("schema").ok_or("missing schema")?;
                let actual = transform_null_to_undefined(value, schema);
                let mut actual_paths = Vec::new();
                undefined_paths(&actual, "$", &mut actual_paths);
                let expected_paths = case
                    .get("undefinedPaths")
                    .and_then(Value::as_array)
                    .ok_or("undefinedPaths is not an array")?
                    .iter()
                    .map(|path| {
                        path.as_str()
                            .map(str::to_owned)
                            .ok_or("path is not a string")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                assert_eq!(
                    actual_paths,
                    expected_paths,
                    "own undefined properties in fixture {}",
                    index + 1
                );
                let expected_compact: Value = serde_json::from_str(
                    case.get("compact")
                        .and_then(Value::as_str)
                        .ok_or("compact result is missing")?,
                )?;
                assert_eq!(
                    actual.into_json(),
                    expected_compact,
                    "serialized transform result in fixture {}",
                    index + 1
                );
                Ok(count + 1)
            },
        )?;
    assert_eq!(count, 20);
    Ok(())
}
