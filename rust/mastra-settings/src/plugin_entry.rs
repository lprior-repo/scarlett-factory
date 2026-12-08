//! Plugin root and entry resolution, mirroring `loader.js` (`resolvePluginRoot`,
//! `resolvePluginEntryPath`, `isInsideDirectory`, `loadPlugins` status). The native side never
//! evaluates plugin code, so an enabled record that passes the path checks is always reported as
//! `LoadFailed`; the message is native-specific, not the SDK's import error text.

use std::path::{Component, Path, PathBuf};

use super::plugin_registry::{MergedPlugin, Source};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    Blocked,
    Inactive,
    /// Matches the loader's `status: "load failed"`; `error` is the message.
    LoadFailed {
        error: String,
    },
}

/// Lexical equivalent of `path.resolve` for absolute paths: drops `.`, pops `..` and drops it at
/// the root.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other),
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

/// `isInsideDirectory`: equal to the root, or below it. Both sides are normalized first.
pub fn is_inside(target: &Path, root: &Path) -> bool {
    normalize(target).starts_with(normalize(root))
}

/// `resolvePluginRoot`. `scope_root` is `getPluginRoot(scope)` for the record's scope.
pub fn resolve_plugin_root(plugin: &MergedPlugin, scope_root: &Path) -> Result<PathBuf, String> {
    let scope_root = normalize(scope_root);
    let root = resolve(&scope_root, &plugin.record.path);
    if plugin.record.source == Source::Github && !is_inside(&root, &scope_root) {
        return Err(format!(
            "Plugin path for \"{}\" must be inside the {} plugin directory",
            plugin.id,
            plugin.scope.as_str()
        ));
    }
    Ok(root)
}

/// `resolvePluginEntryPath`: the entry must stay inside the plugin root.
pub fn resolve_entry_path(plugin: &MergedPlugin, scope_root: &Path) -> Result<PathBuf, String> {
    let root = resolve_plugin_root(plugin, scope_root)?;
    let entry = resolve(&root, &plugin.record.entry);
    if !is_inside(&entry, &root) {
        return Err(format!(
            "Plugin entry for \"{}\" must be inside the plugin directory",
            plugin.id
        ));
    }
    Ok(entry)
}

/// The loader's per-record status, computed without executing any plugin code.
/// Order follows `loadPlugins`: blocked, then inactive, then path checks, then the import step.
pub fn plugin_status(plugin: &MergedPlugin, scope_root: &Path) -> PluginStatus {
    if plugin.blocked {
        return PluginStatus::Blocked;
    }
    if !plugin.record.enabled {
        return PluginStatus::Inactive;
    }
    let entry = match resolve_entry_path(plugin, scope_root) {
        Ok(entry) => entry,
        Err(error) => return PluginStatus::LoadFailed { error },
    };
    // `path.extname` returns the dot-prefixed suffix, or "" when there is none.
    let ext = entry
        .extension()
        .and_then(|e| e.to_str())
        .map_or_else(String::new, |e| format!(".{e}"));
    if ext != ".ts" {
        return PluginStatus::LoadFailed {
            error: format!(
                "Unsupported plugin entry extension \"{ext}\". V1 plugins must use .ts entries."
            ),
        };
    }
    PluginStatus::LoadFailed {
        error: format!(
            "Plugin entry \"{}\" cannot be imported: the native runtime does not evaluate TypeScript plugin modules.",
            plugin.record.entry
        ),
    }
}
