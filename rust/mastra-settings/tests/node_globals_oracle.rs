#![allow(clippy::expect_used)]
//! Global property descriptors as Node 24.14.0 reports them. The plugin entry reads each descriptor in
//! `globalThis` and reports the shape through its `instructions` field; the text must equal Node's output,
//! recorded by running the same probe under `node` 24.14.0.

use std::fs;
use std::process;

use mastra_settings::plugin_modules::load_plugin;
use mastra_settings::plugin_url::file_href;
use serde_json::{Value, json};

const PROBE: &str = "\
const d = Object.getOwnPropertyDescriptor(globalThis, \"process\");\n\
const s = Object.getOwnPropertyDescriptor(globalThis, \"setTimeout\");\n\
globalThis.__result = {\n\
  process: { get: typeof d.get, set: typeof d.set, value: \"value\" in d, enumerable: d.enumerable, configurable: d.configurable },\n\
  setTimeout: { value: \"value\" in s, writable: s.writable, enumerable: s.enumerable, configurable: s.configurable },\n\
};\n";

const NODE_24_14_OUTPUT: &str = r#"{"process":{"get":"function","set":"function","value":false,"enumerable":false,"configurable":true},"setTimeout":{"value":true,"writable":true,"enumerable":true,"configurable":true}}"#;

#[test]
fn global_descriptors_match_node_24_14() {
    let dir = std::env::temp_dir().join(format!("mastra-settings-node-globals-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    let entry = dir.join("entry.mjs");
    fs::write(
        &entry,
        format!(
            "{PROBE}export default {{ id: \"oracle\", instructions: JSON.stringify(globalThis.__result) }};\n"
        ),
    )
    .expect("entry");
    let input = json!({
        "record": { "id": "oracle", "scope": "project", "config": {} },
        "entryPath": file_href(&entry),
        "pluginDir": dir.to_string_lossy(),
        "projectRoot": dir.to_string_lossy(),
        "skillPaths": [],
        "commandPaths": [],
    });
    let outcome = load_plugin(&input.to_string()).expect("load");
    let _ = fs::remove_dir_all(&dir);
    let outcome: Value = serde_json::from_str(&outcome).expect("outcome JSON");
    assert_eq!(
        outcome["status"].as_str(),
        Some("active"),
        "load did not activate: {outcome}"
    );
    let got = outcome["instructions"].as_str().expect("instructions");
    let expected: Value = serde_json::from_str(NODE_24_14_OUTPUT).expect("expected JSON");
    let got: Value = serde_json::from_str(got).expect("probe JSON");
    assert_eq!(got, expected, "global descriptors differ from Node 24.14.0");
}
