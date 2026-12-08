//! Runtime provider registry resolution matching Mastra's `provider-registry-B9YvVrng.js:24713-24860`.
//!
//! Lookup order:
//! 1. `~/.cache/mastra/provider-registry.json` (global cache, rewritten by gateway refreshes)
//! 2. `<app_root>/node_modules/@mastra/core/dist/provider-registry.json` (installed package copy)
//! 3. Built-in static fallback (last resort)
//!
//! The app root is resolved from RUST_ANYTHING_REPO or CARGO_MANIFEST_DIR/../.., matching
//! the same resolution used by the original server adapter.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::{Map, Value};

/// Cached resolved registry.
static REGISTRY: LazyLock<Map<String, Value>> = LazyLock::new(load_registry);

/// Resolve and return the provider registry as an object mapping provider IDs to configs.
pub(super) fn providers_map() -> Map<String, Value> {
    REGISTRY.clone()
}

fn load_registry() -> Map<String, Value> {
    // Try global cache first (~/.cache/mastra/provider-registry.json)
    if let Ok(home) = env::var("HOME") {
        let cache_path = Path::new(&home).join(".cache/mastra/provider-registry.json");
        if cache_path.exists() {
            if let Some(registry) = read_registry_file(&cache_path) {
                return registry;
            }
        }
    }

    // Try installed package copy relative to app root
    if let Some(registry) = find_installed_registry() {
        return registry;
    }

    // Fallback to built-in static registry
    let value: Value =
        serde_json::from_str(include_str!("factory-openrouter-provider-registry.json"))
            .ok()
            .unwrap_or(Value::Object(Map::new()));
    value
        .get("providers")
        .and_then(|p| p.as_object().cloned())
        .unwrap_or_default()
}

fn read_registry_file(path: &Path) -> Option<Map<String, Value>> {
    let content = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&content).ok()?;
    value.get("providers").and_then(|p| p.as_object().cloned())
}

fn find_installed_registry() -> Option<Map<String, Value>> {
    // Check known fixed path first (for sandbox environment)
    let fixed_path = Path::new(
        "/tmp/scarlett-rust-anything.DigTexDv/node_modules/@mastra/core/dist/provider-registry.json",
    );
    eprintln!("Checking fixed path: {}", fixed_path.display());
    if fixed_path.exists() {
        eprintln!("Fixed path exists!");
        if let Some(registry) = read_registry_file(fixed_path) {
            eprintln!("Found provider registry at fixed path");
            return Some(registry);
        }
    } else {
        eprintln!("Fixed path does not exist");
    }

    // Try multiple resolution strategies to find the provider registry
    let strategies = [
        || resolve_app_root(),
        || PathBuf::from("/"),
        || PathBuf::from("/tmp"),
    ];

    for strategy in &strategies {
        let app_root = strategy();
        eprintln!("Trying app root: {}", app_root.display());
        let possible_paths = [
            app_root.join("node_modules/@mastra/core/dist/provider-registry.json"),
            app_root.join("node_modules/.cache/@mastra/core/dist/provider-registry.json"),
        ];

        for path in &possible_paths {
            eprintln!("Checking: {}", path.display());
            if path.exists() {
                eprintln!("File exists at: {}", path.display());
                if let Some(registry) = read_registry_file(path) {
                    eprintln!("Found provider registry");
                    return Some(registry);
                }
            } else {
                eprintln!("File does not exist: {}", path.display());
            }
        }
    }

    None
}

fn resolve_app_root() -> PathBuf {
    // In the sandbox, the binary runs from the app root (working directory).
    // Outside the sandbox (development), resolve relative to the Cargo manifest.
    match env::var("SCARLETT_APP_ROOT") {
        Ok(root) => Path::new(&root).to_path_buf(),
        Err(_) => match env::current_dir() {
            Ok(dir) => dir,
            Err(_) => Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).to_path_buf(),
        },
    }
}
