#![allow(clippy::expect_used)]
//! Replays `fixtures/node_async_hooks/vectors.jsonl`, recorded from Node 24.14.0 by
//! `oracle/generate_async_hooks_vectors.mjs`, against `node:async_hooks` as the plugin runtime serves it.
//! Each vector is a plugin entry that imports `node:async_hooks`; the entry reports the JSON it leaves in
//! `globalThis.__result` through its `instructions` field, and that text must equal Node's output.

use std::fs;
use std::path::PathBuf;
use std::process;

use mastra_settings::plugin_modules::load_plugin;
use mastra_settings::plugin_url::file_href;
use serde_json::{Value, json};

const VECTORS: &str = include_str!("fixtures/node_async_hooks/vectors.jsonl");

/// Runs one case as a plugin entry and returns the JSON text its `instructions` carries.
fn observe(name: &str, source: &str) -> Result<Value, String> {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "mastra-settings-node-async-hooks-{}-{name}",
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
fn node_async_hooks_matches_node_24_14() {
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

/// The recorded vectors do not reach promise hooks, so this checks them directly: an AsyncLocalStorage
/// store must survive `await` and a `then` continuation, and be absent outside the run. This needs the
/// engine's promise events forwarded to the JS promise hooks.
#[test]
fn async_local_storage_survives_await_and_then() {
    let source = r#"
import { AsyncLocalStorage } from "node:async_hooks";
const als = new AsyncLocalStorage();
const out = {};
await als.run("A", async () => {
  await null;
  out.afterAwait = als.getStore();
  await new Promise((resolve) => resolve());
  out.afterThen = als.getStore();
});
out.outside = als.getStore() ?? null;
globalThis.__result = out;
"#;
    let observed = observe("als_across_await", source).expect("plugin loads");
    assert_eq!(
        observed,
        json!({ "afterAwait": "A", "afterThen": "A", "outside": null })
    );
}
