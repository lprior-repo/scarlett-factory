//! Replays `rust/parity/plugin-registry-inputs.jsonl` (materialized as files under a temp root)
//! against `rust/parity/plugin-registry-original.jsonl`, recorded from the shipped loader.

use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use mastra_settings::plugin_entry::{PluginStatus, plugin_status};
use mastra_settings::plugin_registry::{Scope, load_registry_text, merge_registries};
use serde_json::Value;

/// Node reports `active` for a readable `.ts` entry because it imports it. Native code does not
/// evaluate modules, so these ids are the documented `Unevaluated` divergence.
const NATIVE_UNEVALUATED_ACTIVE: &[&str] = &["g-ts-exists"];

fn parity_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../parity")
}

fn read_lines(name: &str) -> Result<Vec<Value>, String> {
    let text = fs::read_to_string(parity_dir().join(name)).map_err(|err| err.to_string())?;
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).map_err(|err| err.to_string()))
        .collect()
}

fn materialize(root: &Path, files: &serde_json::Map<String, Value>) -> Result<(), String> {
    for (rel, content) in files {
        let target = root.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let text = match content {
            Value::String(text) => text.clone(),
            other => format!(
                "{}\n",
                serde_json::to_string_pretty(other).map_err(|err| err.to_string())?
            ),
        };
        fs::write(target, text).map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// `(id, scope, status, error)` as the recorder prints it, with the native status spelled the
/// same way except for the `Unevaluated` divergence.
type Row = (String, String, String, Option<String>);

fn run_case(
    name: &str,
    dirs: &[Value],
    files: &serde_json::Map<String, Value>,
) -> Result<Vec<Row>, String> {
    let root = std::env::temp_dir().join(format!("plugin-oracle-{}-{name}", process::id()));
    let _ = fs::remove_dir_all(&root);
    for dir in dirs {
        fs::create_dir_all(root.join(dir.as_str().ok_or("dir is not a string")?))
            .map_err(|err| err.to_string())?;
    }
    materialize(&root, files)?;
    let global_root = root.join("home/.mastracode/plugins");
    let project_root = root.join("project/.mastracode/plugins");
    let global_text = fs::read_to_string(global_root.join("plugins.json")).ok();
    let project_text = fs::read_to_string(project_root.join("plugins.json")).ok();
    let global = load_registry_text(global_text.as_deref());
    let project = load_registry_text(project_text.as_deref());
    let merged = merge_registries(&global, &project).map_err(|err| err.to_string())?;
    let rows = merged
        .iter()
        .map(|plugin| {
            let scope_root = match plugin.scope {
                Scope::Global => &global_root,
                Scope::Project => &project_root,
            };
            let (status, error) = match plugin_status(plugin, scope_root) {
                PluginStatus::Blocked => ("blocked".to_owned(), None),
                PluginStatus::Inactive => ("inactive".to_owned(), None),
                PluginStatus::LoadFailed { error } => (
                    "load failed".to_owned(),
                    Some(error.replace(&root.display().to_string(), "<ROOT>")),
                ),
                PluginStatus::Unevaluated => ("unevaluated".to_owned(), None),
            };
            (
                plugin.id.clone(),
                plugin.scope.as_str().to_owned(),
                status,
                error,
            )
        })
        .collect();
    let _ = fs::remove_dir_all(&root);
    Ok(rows)
}

/// The recorder's row for the same case, with Node's `active` mapped to the native status.
fn expected_rows(case: &Value) -> Result<Vec<Row>, String> {
    let plugins = case
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or("case has no plugins array")?;
    plugins
        .iter()
        .map(|row| {
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            let scope = row["scope"].as_str().unwrap_or_default().to_owned();
            let status = row["status"].as_str().unwrap_or_default();
            let error = row["error"].as_str().map(str::to_owned);
            let status = match status {
                "active" if NATIVE_UNEVALUATED_ACTIVE.contains(&id.as_str()) => "unevaluated",
                "active" => return Err(format!("unexpected active record {id}")),
                other => other,
            };
            Ok((id, scope, status.to_owned(), error))
        })
        .collect()
}

#[test]
fn recorded_loader_output_matches_native_status_for_every_case() -> Result<(), String> {
    let inputs = read_lines("plugin-registry-inputs.jsonl")?;
    let outputs = read_lines("plugin-registry-original.jsonl")?;
    assert_eq!(inputs.len(), outputs.len(), "one output per input case");
    for (input, output) in inputs.iter().zip(&outputs) {
        let name = input["name"].as_str().unwrap_or_default();
        assert_eq!(output["name"].as_str(), Some(name));
        let files = input["files"]
            .as_object()
            .ok_or("input case has no files object")?;
        let dirs = input["dirs"]
            .as_array()
            .ok_or("input case has no dirs array")?;
        let actual = run_case(name, dirs, files)?;
        let expected = expected_rows(output)?;
        assert_eq!(actual.len(), expected.len(), "case {name}: row count");
        for (got, want) in actual.iter().zip(&expected) {
            assert_eq!(got, want, "case {name}");
        }
    }
    Ok(())
}
