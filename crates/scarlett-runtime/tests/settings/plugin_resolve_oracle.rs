use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use scarlett_runtime::settings::plugin_resolve::resolve_specifier;
use scarlett_runtime::settings::plugin_url::module_path;
use serde_json::Value;

#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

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
    let root = std::env::temp_dir().join(format!(
        "scarlett-settings-resolve-{}-{name}",
        process::id()
    ));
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
fn resolver_matches_node_vectors() -> Result<(), String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/settings/fixtures/plugin_resolve/vectors.yaml");
    let vectors: Vec<Value> = fixture_yaml::read(&path).map_err(|error| error.to_string())?;
    if vectors.len() != 53 {
        return Err(format!("expected 53 Node vectors, found {}", vectors.len()));
    }
    let failures: Vec<String> = vectors
        .iter()
        .filter_map(|vector| check(vector).err())
        .collect();
    assert!(
        failures.is_empty(),
        "{} vector(s) disagree with Node:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}
