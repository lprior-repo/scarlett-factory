use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::plugin_url::{FILE_PREFIX, file_href, module_path, normalize};

const BUILTIN_MODULES: [&str; 68] = [
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "dns/promises",
    "domain",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "module",
    "net",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "repl",
    "stream",
    "stream/consumers",
    "stream/promises",
    "stream/web",
    "string_decoder",
    "sys",
    "timers",
    "timers/promises",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
];
const SCHEME_ONLY_BUILTINS: [&str; 4] = ["sea", "sqlite", "test", "test/reporters"];
const CONDITIONS: [&str; 4] = ["node", "import", "module-sync", "default"];
const MODULE_EXTENSIONS: [&str; 3] = ["js", "json", "node"];

fn base_dir(base: &str) -> PathBuf {
    Path::new(base)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn resolve_specifier(base: &str, name: &str) -> Result<String, String> {
    if let Some(builtin) = name.strip_prefix("node:") {
        return if is_builtin(builtin, true) {
            Ok(name.to_owned())
        } else {
            Err(format!("No such built-in module: {name}"))
        };
    }
    if is_builtin(name, false) {
        return Ok(format!("node:{name}"));
    }
    if name.starts_with(FILE_PREFIX) {
        return resolve_file(base, &module_path(name));
    }
    if name.starts_with('/') {
        return resolve_file(base, Path::new(name));
    }
    if name.starts_with("./") || name.starts_with("../") {
        return resolve_file(base, &base_dir(base).join(name));
    }
    if name.starts_with('#') {
        return resolve_imports(base, name);
    }
    resolve_package(base, name)
}

fn is_builtin(name: &str, scheme: bool) -> bool {
    BUILTIN_MODULES.contains(&name) || (scheme && SCHEME_ONLY_BUILTINS.contains(&name))
}

fn resolve_file(base: &str, target: &Path) -> Result<String, String> {
    let target = normalize(target);
    if target.is_dir() {
        return Err(format!(
            "Directory import '{}' is not supported resolving ES modules imported from {base}",
            path_text(&target)
        ));
    }
    if target.is_file() {
        Ok(file_href(&target))
    } else {
        Err(format!(
            "Cannot find module '{}' imported from {base}",
            path_text(&target)
        ))
    }
}

fn split_package(name: &str) -> (&str, &str) {
    let name_end = if name.starts_with('@') {
        name.match_indices('/')
            .nth(1)
            .map_or(name.len(), |(index, _)| index)
    } else {
        name.find('/').unwrap_or(name.len())
    };
    name.split_at(name_end)
}

fn resolve_package(base: &str, name: &str) -> Result<String, String> {
    let (package, subpath) = split_package(name);
    let mut dir = Some(base_dir(base));
    while let Some(current) = dir {
        let package_dir = current.join("node_modules").join(package);
        if package_dir.is_dir() {
            return resolve_in_package(package, &package_dir, subpath, base);
        }
        dir = current.parent().map(Path::to_path_buf);
    }
    Err(format!(
        "Cannot find package '{package}' imported from {base}"
    ))
}

fn resolve_imports(base: &str, name: &str) -> Result<String, String> {
    let Some((package_dir, manifest)) = nearest_manifest(&base_dir(base))? else {
        return Err(format!(
            "Package import specifier \"{name}\" is not defined imported from {base}"
        ));
    };
    let manifest_path = package_dir.join("package.json");
    let target = manifest
        .get("imports")
        .and_then(Value::as_object)
        .and_then(|map| match_key(map, name));
    let Some(target) = target else {
        return Err(format!(
            "Package import specifier \"{name}\" is not defined in package {} imported from {base}",
            path_text(&manifest_path)
        ));
    };
    resolve_target(&package_dir, &manifest_path, &target, base)
}

fn nearest_manifest(start: &Path) -> Result<Option<(PathBuf, Value)>, String> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        if let Some(manifest) = read_manifest(&current.join("package.json"))? {
            return Ok(Some((current.to_path_buf(), manifest)));
        }
        dir = current.parent();
    }
    Ok(None)
}

fn read_manifest(path: &Path) -> Result<Option<Value>, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| format!("Invalid package config {}: {err}", path_text(path))),
        Err(_) => Ok(None),
    }
}

fn resolve_target(
    package_dir: &Path,
    manifest_path: &Path,
    target: &str,
    base: &str,
) -> Result<String, String> {
    if target.starts_with("./") {
        resolve_file(base, &package_dir.join(target))
    } else {
        resolve_package(&path_text(manifest_path), target)
    }
}

fn pick_target(value: &Value, capture: Option<&str>) -> Option<String> {
    match value {
        Value::String(target) => Some(match capture {
            Some(capture) => target.replace('*', capture),
            None => target.clone(),
        }),
        Value::Array(options) => options
            .iter()
            .find_map(|option| pick_target(option, capture)),
        Value::Object(conditions) => conditions
            .iter()
            .filter(|(key, _)| CONDITIONS.contains(&key.as_str()))
            .find_map(|(_, target)| pick_target(target, capture)),
        _ => None,
    }
}

fn match_key(map: &Map<String, Value>, key: &str) -> Option<String> {
    if let Some(value) = map.get(key) {
        return pick_target(value, None);
    }
    map.iter()
        .filter_map(|(pattern, value)| {
            let (prefix, suffix) = pattern.split_once('*')?;
            let capture = key.strip_prefix(prefix)?.strip_suffix(suffix)?;
            Some((prefix.len(), value, capture))
        })
        .max_by_key(|(len, _, _)| *len)
        .and_then(|(_, value, capture)| pick_target(value, Some(capture)))
}

fn resolve_in_package(
    package: &str,
    package_dir: &Path,
    subpath: &str,
    base: &str,
) -> Result<String, String> {
    let manifest_path = package_dir.join("package.json");
    let manifest = read_manifest(&manifest_path)?;
    let key = if subpath.is_empty() {
        ".".to_owned()
    } else {
        format!(".{subpath}")
    };
    if let Some(exports) = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("exports"))
    {
        let has_subpath_keys = exports
            .as_object()
            .is_some_and(|map| map.keys().any(|k| k.starts_with('.')));
        let target = if has_subpath_keys {
            exports.as_object().and_then(|map| match_key(map, &key))
        } else if key == "." {
            pick_target(exports, None)
        } else {
            None
        };
        let Some(target) = target else {
            return Err(if key == "." {
                format!(
                    "No \"exports\" main defined in {} imported from {base}",
                    path_text(&manifest_path)
                )
            } else {
                format!(
                    "Package subpath '{key}' is not defined by \"exports\" in {} imported from {base}",
                    path_text(&manifest_path)
                )
            });
        };
        return resolve_target(package_dir, &manifest_path, &target, base);
    }
    if !subpath.is_empty() {
        return resolve_subpath(package, package_dir, subpath, base);
    }
    let main = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("main"))
        .and_then(Value::as_str);
    legacy_main(package_dir, main).map_or_else(
        || {
            let missing =
                main.map_or_else(|| package_dir.join("index.js"), |m| package_dir.join(m));
            Err(format!(
                "Cannot find package '{}' imported from {base}",
                path_text(&normalize(&missing))
            ))
        },
        |file| Ok(file_href(&file)),
    )
}

fn resolve_subpath(
    package: &str,
    package_dir: &Path,
    subpath: &str,
    base: &str,
) -> Result<String, String> {
    let target = normalize(&package_dir.join(subpath.trim_start_matches('/')));
    if target.exists() {
        return resolve_file(base, &target);
    }
    let hint = MODULE_EXTENSIONS
        .iter()
        .find(|ext| with_suffix(&target, &format!(".{ext}")).is_file())
        .map(|ext| format!("\nDid you mean to import \"{package}{subpath}.{ext}\"?"))
        .unwrap_or_default();
    Err(format!(
        "Cannot find module '{}' imported from {base}{hint}",
        path_text(&target)
    ))
}

fn legacy_main(package_dir: &Path, main: Option<&str>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(main) = main {
        let stem = package_dir.join(main);
        candidates.push(stem.clone());
        candidates.extend(MODULE_EXTENSIONS.map(|ext| with_suffix(&stem, &format!(".{ext}"))));
        candidates.extend(MODULE_EXTENSIONS.map(|ext| stem.join(format!("index.{ext}"))));
    }
    candidates.extend(MODULE_EXTENSIONS.map(|ext| package_dir.join(format!("index.{ext}"))));
    candidates
        .iter()
        .map(|candidate| normalize(candidate))
        .find(|candidate| candidate.is_file())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}
