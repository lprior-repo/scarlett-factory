//! Plugin root and entry resolution, and the per-record status from `loader.js`
//! (`resolvePluginRoot`, `resolvePluginEntryPath`, `importPluginModule`, `loadPluginRecord`).
//!
//! Entry checks run natively; the module is evaluated by `plugin_modules::load_plugin`.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use super::plugin_modules::load_plugin;
use super::plugin_registry::{MergedPlugin, Source};
use super::plugin_url::plugin_entry_href;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    Blocked,
    Inactive,
    /// `status: "load failed"`, with the loader's message.
    LoadFailed {
        error: String,
    },
    /// `status: "active"`: the entry evaluated and its exports validated.
    Active {
        instructions: Option<String>,
        tool_names: Vec<String>,
        skill_paths: Vec<String>,
        command_paths: Vec<String>,
    },
}

/// Lexical `path.resolve` for absolute paths: drops `.`, pops `..` without leaving the root.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
        }
    }
    out
}

/// `path.resolve(base, rel)`: an absolute `rel` wins, otherwise `rel` joins onto `base`.
fn resolve(base: &Path, rel: &str) -> PathBuf {
    let rel = Path::new(rel);
    if rel.is_absolute() {
        normalize(rel)
    } else {
        normalize(&base.join(rel))
    }
}

/// `isInsideDirectory`: equal to the root or below it.
fn is_inside(target: &Path, root: &Path) -> bool {
    normalize(target).starts_with(normalize(root))
}

/// `resolvePluginRoot`. Only `github` records are contained to the scope root; `local` records
/// may point anywhere. `scope_root` is `getPluginRoot(scope)` for the record's scope.
fn resolve_plugin_root(plugin: &MergedPlugin, scope_root: &Path) -> Result<PathBuf, String> {
    let scope_root = normalize(scope_root);
    let plugin_root = resolve(&scope_root, &plugin.record.path);
    if plugin.record.source == Source::Github && !is_inside(&plugin_root, &scope_root) {
        return Err(format!(
            "Plugin path for \"{}\" must be inside the {} plugin directory",
            plugin.id,
            plugin.scope.as_str()
        ));
    }
    Ok(plugin_root)
}

/// `resolvePluginEntryPath`: the entry must stay inside the plugin root.
fn resolve_entry_path(plugin: &MergedPlugin, scope_root: &Path) -> Result<PathBuf, String> {
    let plugin_root = resolve_plugin_root(plugin, scope_root)?;
    let entry = resolve(&plugin_root, &plugin.record.entry);
    if !is_inside(&entry, &plugin_root) {
        return Err(format!(
            "Plugin entry for \"{}\" must be inside the plugin directory",
            plugin.id
        ));
    }
    Ok(entry)
}

/// Node's `path.extname`: the suffix of the final segment from its last dot. A leading dot
/// (`.ts`) or a `..` segment has no extension.
fn node_extname(path: &Path) -> &str {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return "";
    };
    match name.rfind('.') {
        Some(index) if index > 0 => &name[index..],
        _ => "",
    }
}

/// libuv's message for the errnos a plugin entry can realistically hit.
fn errno_text(errno: i32) -> Option<(&'static str, &'static str)> {
    Some(match errno {
        1 => ("EPERM", "operation not permitted"),
        2 => ("ENOENT", "no such file or directory"),
        13 => ("EACCES", "permission denied"),
        20 => ("ENOTDIR", "not a directory"),
        21 => ("EISDIR", "illegal operation on a directory"),
        40 => ("ELOOP", "too many symbolic links encountered"),
        _ => return None,
    })
}

/// Formats an I/O error the way Node's `fs` does: `CODE: text, syscall 'path'`, with the path
/// omitted for `read`.
fn fs_error(err: &io::Error, syscall: &str, path: Option<&Path>) -> String {
    let Some((code, text)) = err.raw_os_error().and_then(errno_text) else {
        return err.to_string();
    };
    match path {
        Some(path) => format!("{code}: {text}, {syscall} '{}'", path.display()),
        None => format!("{code}: {text}, {syscall}"),
    }
}

/// The `.ts` check and the `readFileSync` step of `importPluginModule`. Opening a directory
/// succeeds, so the read probe is what produces Node's `EISDIR`.
fn check_entry_readable(entry: &Path) -> Result<(), String> {
    let extension = node_extname(entry);
    if extension != ".ts" {
        return Err(format!(
            "Unsupported plugin entry extension \"{extension}\". V1 plugins must use .ts entries."
        ));
    }
    let mut file = File::open(entry).map_err(|err| fs_error(&err, "open", Some(entry)))?;
    let mut probe = [0u8; 1];
    file.read(&mut probe)
        .map(|_| ())
        .map_err(|err| fs_error(&err, "read", None))
}

/// The loader's per-record status. Order follows `loadPlugins`: blocked, inactive, then the
/// `loadPluginRecord` steps. `project_root` is `options.projectRoot`, the context's `cwd`.
pub fn plugin_status(
    plugin: &MergedPlugin,
    scope_root: &Path,
    project_root: &Path,
) -> PluginStatus {
    if plugin.blocked {
        return PluginStatus::Blocked;
    }
    if !plugin.record.enabled {
        return PluginStatus::Inactive;
    }
    evaluate(plugin, scope_root, project_root)
        .unwrap_or_else(|error| PluginStatus::LoadFailed { error })
}

/// The `loadPluginRecord` steps from entry resolution through the loader's result.
fn evaluate(
    plugin: &MergedPlugin,
    scope_root: &Path,
    project_root: &Path,
) -> Result<PluginStatus, String> {
    let entry = resolve_entry_path(plugin, scope_root)?;
    check_entry_readable(&entry)?;
    let plugin_root = resolve_plugin_root(plugin, scope_root)?;
    let input = json!({
        "record": {
            "id": plugin.id,
            "scope": plugin.scope.as_str(),
            "config": plugin.record.config,
        },
        "entryPath": plugin_entry_href(&entry)?,
        "pluginDir": entry.parent().map(path_text).unwrap_or_default(),
        "projectRoot": path_text(project_root),
        "skillPaths": existing_asset_dirs(&plugin_root, "skills"),
        "commandPaths": existing_asset_dirs(&plugin_root, "commands"),
    });
    let outcome: Value =
        serde_json::from_str(&load_plugin(&input.to_string())?).map_err(|err| err.to_string())?;
    match outcome["status"].as_str() {
        Some("active") => Ok(PluginStatus::Active {
            instructions: outcome["instructions"].as_str().map(str::to_owned),
            tool_names: strings(&outcome["toolNames"]),
            skill_paths: strings(&outcome["skillPaths"]),
            command_paths: strings(&outcome["commandPaths"]),
        }),
        Some("load failed") => Ok(PluginStatus::LoadFailed {
            error: outcome["error"].as_str().unwrap_or_default().to_owned(),
        }),
        other => Err(format!("unexpected loader status {other:?}")),
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `resolveExistingAssetDirs`: the directory when it exists, otherwise nothing.
fn existing_asset_dirs(plugin_root: &Path, dirname: &str) -> Vec<String> {
    let dir = plugin_root.join(dirname);
    if dir.is_dir() {
        vec![path_text(&dir)]
    } else {
        Vec::new()
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
