//! Behavior checks for the plugin registry and loader status, transcribed from
//! `plugins/registry.js` (`validatePluginRegistry`, `mergePluginRegistries`) and `plugins/loader.js`.
//! Divergence: the native loader never evaluates `.ts` modules, so enabled plugins with valid
//! paths report a native-specific load failure instead of importing.

use std::path::Path;

use mastra_settings::plugin_entry::{PluginStatus, plugin_status};
use mastra_settings::plugin_registry::{
    MergedPlugin, PluginRegistry, Scope, merge_registries, validate_registry,
};
use serde_json::json;

const GLOBAL_ROOT: &str = "/home/u/.mastracode/plugins";
const PROJECT_ROOT: &str = "/work/app/.mastracode/plugins";

fn registry(raw: serde_json::Value) -> PluginRegistry {
    validate_registry(&raw)
}

fn merged(global: &serde_json::Value, project: &serde_json::Value) -> Vec<MergedPlugin> {
    merge_registries(&registry(global.clone()), &registry(project.clone()))
}

fn scope_root(scope: Scope) -> &'static Path {
    match scope {
        Scope::Global => Path::new(GLOBAL_ROOT),
        Scope::Project => Path::new(PROJECT_ROOT),
    }
}

fn status_of(plugin: &MergedPlugin) -> PluginStatus {
    plugin_status(plugin, scope_root(plugin.scope))
}

#[test]
fn malformed_records_are_dropped_and_config_keeps_only_scalars() {
    let reg = registry(json!({
        "plugins": {
            "ok": {
                "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e.ts",
                "config": { "a": "x", "b": true, "c": 3, "d": null, "": "blank" }
            },
            "bad-source": { "enabled": true, "source": "npm", "specifier": "s", "path": "p", "entry": "e" },
            "missing-entry": { "enabled": true, "source": "local", "specifier": "s", "path": "p" },
            "  ": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e" }
        },
        "disabledPlugins": ["b", "a", "b", 7]
    }));
    let ids: Vec<&str> = reg.plugins.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["ok"]);
    let config = reg.plugins[0].1.config.clone().unwrap_or_default();
    assert_eq!(config.len(), 2);
    assert_eq!(reg.disabled_plugins, ["a", "b"]);
}

#[test]
fn non_object_containers_collapse_to_empty() {
    assert_eq!(registry(json!([1, 2])), PluginRegistry::default());
    assert_eq!(
        registry(json!({ "plugins": [] })),
        PluginRegistry::default()
    );
}

#[test]
fn project_record_replaces_global_with_same_id_and_project_sorts_first() {
    let global = json!({ "plugins": {
        "shared": { "enabled": true, "source": "local", "specifier": "g", "path": "g", "entry": "g.ts" },
        "zeta": { "enabled": true, "source": "local", "specifier": "z", "path": "z", "entry": "z.ts" }
    }});
    let project = json!({ "plugins": {
        "shared": { "enabled": false, "source": "local", "specifier": "p", "path": "p", "entry": "p.ts" },
        "alpha": { "enabled": true, "source": "local", "specifier": "a", "path": "a", "entry": "a.ts" }
    }});
    let merged = merged(&global, &project);
    let order: Vec<(&str, Scope)> = merged.iter().map(|p| (p.id.as_str(), p.scope)).collect();
    assert_eq!(
        order,
        [
            ("alpha", Scope::Project),
            ("shared", Scope::Project),
            ("zeta", Scope::Global),
        ]
    );
}

#[test]
fn disabled_list_from_either_scope_blocks_and_reports_blocked() {
    let global = json!({ "plugins": {
        "g": { "enabled": true, "source": "local", "specifier": "g", "path": "g", "entry": "g.ts" }
    }, "disabledPlugins": ["g"] });
    let project = json!({});
    let merged = merged(&global, &project);
    assert_eq!(status_of(&merged[0]), PluginStatus::Blocked);
}

#[test]
fn disabled_record_reports_inactive() {
    let project = json!({ "plugins": {
        "p": { "enabled": false, "source": "local", "specifier": "p", "path": "p", "entry": "p.ts" }
    }});
    let merged = merged(&json!({}), &project);
    assert_eq!(status_of(&merged[0]), PluginStatus::Inactive);
}

#[test]
fn github_path_escaping_scope_root_fails_with_loader_message() {
    let project = json!({ "plugins": {
        "esc": { "enabled": true, "source": "github", "specifier": "s", "path": "../../outside", "entry": "e.ts" }
    }});
    let merged = merged(&json!({}), &project);
    assert_eq!(
        status_of(&merged[0]),
        PluginStatus::LoadFailed {
            error: "Plugin path for \"esc\" must be inside the project plugin directory".to_owned()
        }
    );
}

#[test]
fn entry_escaping_plugin_root_fails_with_loader_message() {
    let project = json!({ "plugins": {
        "esc": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "../../x.ts" }
    }});
    let merged = merged(&json!({}), &project);
    assert_eq!(
        status_of(&merged[0]),
        PluginStatus::LoadFailed {
            error: "Plugin entry for \"esc\" must be inside the plugin directory".to_owned()
        }
    );
}

#[test]
fn non_ts_entry_fails_with_loader_extension_message() {
    let project = json!({ "plugins": {
        "js": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "index.js" }
    }});
    let merged = merged(&json!({}), &project);
    assert_eq!(
        status_of(&merged[0]),
        PluginStatus::LoadFailed {
            error: "Unsupported plugin entry extension \".js\". V1 plugins must use .ts entries."
                .to_owned()
        }
    );
}

#[test]
fn ts_entry_reports_native_load_failure() {
    let project = json!({ "plugins": {
        "t": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "src/index.ts" }
    }});
    let merged = merged(&json!({}), &project);
    assert!(matches!(
        status_of(&merged[0]),
        PluginStatus::LoadFailed { ref error } if error.contains("does not evaluate TypeScript")
    ));
}
