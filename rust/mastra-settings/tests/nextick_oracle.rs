#![allow(clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::process;

use mastra_settings::plugin_modules::load_plugin;
use mastra_settings::plugin_url::file_href;
use serde_json::{Value, json};

const VECTORS: &str = include_str!("fixtures/node_nextick/vectors.jsonl");

fn observe(name: &str, source: &str) -> Result<Value, String> {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "mastra-settings-node-nextick-{}-{name}",
        process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|err| format!("{name}: {err}"))?;
    let entry = dir.join("entry.mjs");
    let body = format!(
        "{source}\nexport default {{ id: \"oracle\", instructions: JSON.stringify(globalThis.__result) }};\n"
    );
    fs::write(&entry, body).map_err(|err| format!("{name}: {err}"))?;
    let input = json!({
        "record": { "id": "oracle", "scope": "project", "config": {} },
        "entryPath": file_href(&entry),
        "pluginDir": dir.to_string_lossy(),
        "projectRoot": dir.to_string_lossy(),
        "skillPaths": [],
        "commandPaths": [],
    });
    let outcome = load_plugin(&input.to_string());
    let _ = fs::remove_dir_all(&dir);
    let outcome: Value = serde_json::from_str(&outcome?).map_err(|err| err.to_string())?;
    match outcome["status"].as_str() {
        Some("active") => {
            let text = outcome["instructions"]
                .as_str()
                .ok_or_else(|| format!("{name}: no instructions"))?;
            serde_json::from_str(text).map_err(|err| format!("{name}: {err}"))
        }
        _ => Err(format!(
            "{name}: {}",
            outcome["error"].as_str().unwrap_or("load failed")
        )),
    }
}

#[test]
fn nextick_matches_node_24_14() {
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for line in VECTORS.lines().filter(|line| !line.trim().is_empty()) {
        let vector: Value = serde_json::from_str(line).expect("vector line is JSON");
        let name = vector["name"].as_str().expect("name");
        let source = vector["source"].as_str().expect("source");
        let expected: Value = serde_json::from_str(vector["expected"].as_str().expect("expected"))
            .expect("expected is JSON");
        checked += 1;
        match observe(name, source) {
            Ok(got) if got == expected => {}
            Ok(got) => failures.push(format!(
                "{name}: Node gives {expected}, runtime gives {got}"
            )),
            Err(err) => failures.push(format!("{name}: runtime error: {err}")),
        }
    }
    assert!(checked > 0, "no vectors replayed");
    assert!(
        failures.is_empty(),
        "{} of {checked} vectors differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn nextick_preserves_order_across_multiple_queue_chunks() -> Result<(), String> {
    let source = r#"
const count = 4097;
const seen = [];
await new Promise(resolve => {
  for (let i = 0; i < count; i++) {
    process.nextTick(() => {
      seen.push(i);
      if (i === 0) process.nextTick(() => seen.push('nested'));
      if (i === count - 1) process.nextTick(resolve);
    });
  }
});
const again = [];
await new Promise(resolve => {
  for (let i = 0; i < 2050; i++) {
    process.nextTick(() => {
      again.push(i);
      if (i === 2049) resolve();
    });
  }
});
globalThis.__result = {
  count: seen.length,
  ordered: seen.slice(0, count).every((value, index) => value === index),
  nested: seen[count],
  secondBatch: again.length === 2050 && again.every((value, index) => value === index),
};
"#;
    let actual = observe("chunked", source)?;
    assert_eq!(
        actual,
        json!({"count":4098,"ordered":true,"nested":"nested","secondBatch":true})
    );
    Ok(())
}
