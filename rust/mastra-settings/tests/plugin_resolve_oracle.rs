//! Replays `fixtures/resolve/vectors.jsonl`, recorded from Node 24.14.0, against
//! `plugin_modules::resolve_specifier`. Each vector builds its files in a scratch tree and expects
//! the same `file:` href, `node:path`, or error text Node produced.

use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use mastra_settings::plugin_modules::resolve_specifier;
use mastra_settings::plugin_url::module_path;
use serde_json::Value;

const VECTORS: &str = include_str!("fixtures/resolve/vectors.jsonl");

fn text<'a>(vector: &'a Value, key: &str) -> Result<&'a str, String> {
    vector
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("vector lacks string field {key}"))
}

fn substitute(template: &str, root: &Path) -> String {
    template.replace("<ROOT>", &root.to_string_lossy())
}

fn scratch_root(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("mastra-settings-resolve-{}-{name}", process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

fn write_files(root: &Path, files: &Value) -> std::io::Result<()> {
    for (relative, contents) in files.as_object().into_iter().flatten() {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, contents.as_str().unwrap_or_default())?;
    }
    Ok(())
}

/// Maps a resolved `file:` href to its filesystem path, the form the vectors record.
fn observed(result: Result<String, String>) -> Result<String, String> {
    result.map(|module| {
        if module.starts_with("file://") {
            module_path(&module).to_string_lossy().into_owned()
        } else {
            module
        }
    })
}

fn check(vector: &Value) -> Result<(), String> {
    let name = text(vector, "name")?;
    let root = scratch_root(name);
    let outcome = check_in(vector, name, &root);
    let _ = fs::remove_dir_all(&root);
    outcome
}

fn check_in(vector: &Value, name: &str, root: &Path) -> Result<(), String> {
    write_files(root, vector.get("files").unwrap_or(&Value::Null))
        .map_err(|err| format!("{name}: writing fixture files: {err}"))?;
    let base = root
        .join(text(vector, "base")?)
        .to_string_lossy()
        .into_owned();
    let specifier = substitute(text(vector, "specifier")?, root);
    let expected: Result<String, String> = match (vector.get("ok"), vector.get("error")) {
        (Some(_), _) => Ok(substitute(text(vector, "ok")?, root)),
        (None, Some(_)) => Err(substitute(text(vector, "error")?, root)),
        (None, None) => return Err(format!("{name}: vector has neither ok nor error")),
    };
    let got = observed(resolve_specifier(&base, &specifier));
    if got == expected {
        Ok(())
    } else {
        Err(format!(
            "{name}: Node gives {expected:?}, resolver gives {got:?}"
        ))
    }
}

#[test]
fn resolver_matches_node_vectors() {
    let failures: Vec<String> = VECTORS
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| match serde_json::from_str::<Value>(line) {
            Ok(vector) => check(&vector).err(),
            Err(err) => Some(format!("unreadable vector line: {err}")),
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} vector(s) disagree with Node:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
