use scarlett_runtime::settings::plugin_registry::{merge_registries, validate_registry};
use serde_json::Value;

const INPUTS: &str = include_str!("../../../../rust/parity/plugin-registry-inputs.jsonl");
const OUTPUTS: &str = include_str!("../../../../rust/parity/plugin-registry-original.jsonl");
const COLLATION: &str = include_str!("../../../../rust/parity/collation-vectors.jsonl");

fn lines<const N: usize>(text: &'static str) -> Result<Vec<Value>, String> {
    let rows: Vec<Value> = text
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).map_err(|error| error.to_string()))
        .collect::<Result<_, _>>()?;
    assert_eq!(rows.len(), N);
    Ok(rows)
}

#[test]
fn captured_registry_cases_preserve_scope_order_and_enablement_contracts() -> Result<(), String> {
    let inputs = lines::<18>(INPUTS)?;
    let outputs = lines::<18>(OUTPUTS)?;
    for (input, output) in inputs.iter().zip(outputs.iter()) {
        assert_eq!(input["name"], output["name"]);
        let files = &input["files"];
        let global = validate_registry(&files["home/.scarlettcode/plugins/plugins.json"]);
        let project = validate_registry(&files["project/.scarlettcode/plugins/plugins.json"]);
        let merged = merge_registries(&global, &project).map_err(|error| error.to_string())?;
        let captured = output["plugins"]
            .as_array()
            .ok_or_else(|| "plugin rows are not an array".to_owned())?;
        let actual: Vec<(String, String)> = merged
            .iter()
            .map(|plugin| (plugin.id.clone(), plugin.scope.as_str().to_owned()))
            .collect();
        let expected: Vec<(String, String)> = captured
            .iter()
            .map(|plugin| {
                Ok((
                    plugin["id"]
                        .as_str()
                        .ok_or_else(|| "captured plugin id is not a string".to_owned())?
                        .to_owned(),
                    plugin["scope"]
                        .as_str()
                        .ok_or_else(|| "captured plugin scope is not a string".to_owned())?
                        .to_owned(),
                ))
            })
            .collect::<Result<_, String>>()?;
        assert_eq!(actual, expected, "{}", input["name"]);
        for (plugin, expected) in merged.iter().zip(captured) {
            match expected["status"].as_str() {
                Some("blocked") => assert!(plugin.blocked, "{}", plugin.id),
                Some("inactive") => assert!(!plugin.record.enabled, "{}", plugin.id),
                Some("active" | "load failed") => {
                    assert!(plugin.record.enabled && !plugin.blocked, "{}", plugin.id)
                }
                other => return Err(format!("unexpected captured status {other:?}")),
            }
        }
    }
    Ok(())
}

#[test]
fn captured_collation_vectors_match_icu_ordering() -> Result<(), String> {
    let collator = scarlett_runtime::settings::plugin_registry::id_collator()
        .map_err(|error| error.to_string())?;
    for row in lines::<4096>(COLLATION)? {
        let a = row["a"]
            .as_str()
            .ok_or_else(|| "left id is not a string".to_owned())?;
        let b = row["b"]
            .as_str()
            .ok_or_else(|| "right id is not a string".to_owned())?;
        let expected = row["cmp"]
            .as_i64()
            .ok_or_else(|| "comparison is not an integer".to_owned())?
            .signum();
        let actual = collator.compare(a, b) as i64;
        assert_eq!(actual.signum(), expected, "{a:?} vs {b:?}");
    }
    Ok(())
}
