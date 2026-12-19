use std::io;
use std::path::{Path, PathBuf};

use scarlett_core::contracts::js_json::parse_js_json;
use serde_json::Value;

pub fn candidate_paths(package_root: &Path, cwd: &Path) -> Vec<PathBuf> {
    vec![
        package_root.join("dist/provider-registry.json"),
        package_root.join("src/llm/model/provider-registry.json"),
        cwd.join("packages/core/src/llm/model/provider-registry.json"),
        cwd.join("src/llm/model/provider-registry.json"),
    ]
}

pub fn load_registry(candidates: &[PathBuf]) -> Option<Value> {
    let mut errors = Vec::new();
    for path in candidates {
        let content = match std::fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                errors.push(format!(
                    "{}: {}",
                    path.display(),
                    read_message(&error, path)
                ));
                continue;
            }
        };
        match parse_js_json(&content) {
            Ok(value) => return Some(value),
            Err(_) => {
                eprintln!(
                    "[GatewayRegistry] Detected corrupted provider-registry.json at {}. Deleting corrupted file and falling back to static registry.",
                    path.display()
                );
                let _ = std::fs::remove_file(path);
                return None;
            }
        }
    }
    eprintln!(
        "[GatewayRegistry] Could not load provider registry from any path. Falling back to static registry.\nTried paths:\n{}",
        errors.join("\n")
    );
    None
}

fn read_message(error: &io::Error, path: &Path) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => format!(
            "ENOENT: no such file or directory, open '{}'",
            path.display()
        ),
        _ => error.to_string(),
    }
}
