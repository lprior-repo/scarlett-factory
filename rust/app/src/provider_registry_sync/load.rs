//! `loadRegistry`'s file search (provider-registry-B9YvVrng.js:24808-24850): four candidate paths tried in order.
//! A file that fails to read or parse as JSON is skipped, except a parse failure, which deletes that file and stops.

use std::io;
use std::path::{Path, PathBuf};

use mastra_contracts::js_json::{JsonParseError, parse_js_json};
use serde_json::Value;

/// The paths `loadRegistry` tries, in order: the installed `dist/`, the package's `src/`, then the working directory's
/// `packages/core/src/` and `src/`.
pub fn candidate_paths(package_root: &Path, cwd: &Path) -> Vec<PathBuf> {
    vec![
        package_root.join("dist/provider-registry.json"),
        package_root.join("src/llm/model/provider-registry.json"),
        cwd.join("packages/core/src/llm/model/provider-registry.json"),
        cwd.join("src/llm/model/provider-registry.json"),
    ]
}

/// The first candidate that reads and parses, or `None` when the original falls back to its static registry.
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
            Err(JsonParseError::Syntax(_)) => {
                eprintln!(
                    "[GatewayRegistry] Detected corrupted provider-registry.json at {}. Deleting corrupted file and falling back to static registry.",
                    path.display()
                );
                let _ = std::fs::remove_file(path);
                return None;
            }
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    eprintln!(
        "[GatewayRegistry] Could not load provider registry from any path. Falling back to static registry.\nTried paths:\n{}",
        errors.join("\n")
    );
    None
}

/// Node's `err.message` for a failed read: `ENOENT` in Node's wording, otherwise the OS description.
fn read_message(error: &io::Error, path: &Path) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => format!(
            "ENOENT: no such file or directory, open '{}'",
            path.display()
        ),
        _ => error.to_string(),
    }
}
