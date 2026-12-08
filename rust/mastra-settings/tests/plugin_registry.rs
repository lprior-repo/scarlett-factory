//! Behavior checks for the plugin registry and loader status, transcribed from
//! `plugins/registry.js` (`validatePluginRegistry`, `mergePluginRegistries`) and `plugins/loader.js`.
//! Readable `.ts` entries are evaluated as ES modules and their plugin export is validated.

use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use mastra_settings::plugin_entry::{PluginStatus, plugin_status};
use mastra_settings::plugin_registry::{
    MergedPlugin, PluginRegistry, Scope, merge_registries, validate_registry,
};
use serde_json::{Value, json};

/// A scratch home and project tree under the temp dir, removed on drop.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("mastra-settings-plugin-{}-{name}", process::id()));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::create_dir_all(&root);
        Self { root }
    }

    fn scope_root(&self, scope: Scope) -> PathBuf {
        match scope {
            Scope::Global => self.root.join("home/.mastracode/plugins"),
            Scope::Project => self.root.join("project/.mastracode/plugins"),
        }
    }

    fn write(&self, rel: &str, content: &str) {
        let target = self.root.join(rel);
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(target, content);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn registry(raw: &Value) -> PluginRegistry {
    validate_registry(raw)
}

fn merged(global: &Value, project: &Value) -> Result<Vec<MergedPlugin>, String> {
    merge_registries(&registry(global), &registry(project)).map_err(|err| err.to_string())
}

fn status_of(plugin: &MergedPlugin, fixture: &Fixture) -> PluginStatus {
    plugin_status(
        plugin,
        &fixture.scope_root(plugin.scope),
        &fixture.root.join("project"),
    )
}

#[test]
fn malformed_records_are_dropped_and_config_keeps_only_scalars() {
    let reg = registry(&json!({
        "plugins": {
            "ok": {
                "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e.ts",
                "config": { "a": "x", "b": true, "c": 3, "d": null, "": "blank" }
            },
            "bad-source": { "enabled": true, "source": "npm", "specifier": "s", "path": "p", "entry": "e" },
            "missing-entry": { "enabled": true, "source": "local", "specifier": "s", "path": "p" },
            "  ": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e" },
            "__proto__": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e" }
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
fn plugin_ids_follow_object_entries_order_with_index_keys_first() {
    let reg = registry(&json!({ "plugins": {
        "zeta": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e.ts" },
        "10": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e.ts" },
        "2": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e.ts" },
        "alpha": { "enabled": true, "source": "local", "specifier": "s", "path": "p", "entry": "e.ts" }
    }}));
    let ids: Vec<&str> = reg.plugins.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["2", "10", "zeta", "alpha"]);
}

#[test]
fn non_object_containers_collapse_to_empty() {
    assert_eq!(registry(&json!([1, 2])), PluginRegistry::default());
    assert_eq!(
        registry(&json!({ "plugins": [] })),
        PluginRegistry::default()
    );
}

#[test]
fn project_record_replaces_global_with_same_id_and_project_sorts_first() -> Result<(), String> {
    let global = json!({ "plugins": {
        "shared": { "enabled": true, "source": "local", "specifier": "g", "path": "g", "entry": "g.ts" },
        "zeta": { "enabled": true, "source": "local", "specifier": "z", "path": "z", "entry": "z.ts" }
    }});
    let project = json!({ "plugins": {
        "shared": { "enabled": false, "source": "local", "specifier": "p", "path": "p", "entry": "p.ts" },
        "alpha": { "enabled": true, "source": "local", "specifier": "a", "path": "a", "entry": "a.ts" }
    }});
    let merged = merged(&global, &project)?;
    let order: Vec<(&str, Scope)> = merged.iter().map(|p| (p.id.as_str(), p.scope)).collect();
    assert_eq!(
        order,
        [
            ("alpha", Scope::Project),
            ("shared", Scope::Project),
            ("zeta", Scope::Global),
        ]
    );
    Ok(())
}

#[test]
fn disabled_list_from_either_scope_blocks_and_reports_blocked() -> Result<(), String> {
    let fixture = Fixture::new("blocked");
    let global = json!({ "plugins": {
        "g": { "enabled": true, "source": "local", "specifier": "g", "path": "g", "entry": "g.ts" }
    }, "disabledPlugins": ["g"] });
    let merged = merged(&global, &json!({}))?;
    assert_eq!(status_of(&merged[0], &fixture), PluginStatus::Blocked);
    Ok(())
}

#[test]
fn disabled_record_reports_inactive() -> Result<(), String> {
    let fixture = Fixture::new("inactive");
    let project = json!({ "plugins": {
        "p": { "enabled": false, "source": "local", "specifier": "p", "path": "p", "entry": "p.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(status_of(&merged[0], &fixture), PluginStatus::Inactive);
    Ok(())
}

#[test]
fn github_path_escaping_scope_root_fails_with_loader_message() -> Result<(), String> {
    let fixture = Fixture::new("github-escape");
    let project = json!({ "plugins": {
        "esc": { "enabled": true, "source": "github", "specifier": "s", "path": "../../outside", "entry": "e.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::LoadFailed {
            error: "Plugin path for \"esc\" must be inside the project plugin directory".to_owned()
        }
    );
    Ok(())
}

#[test]
fn local_path_outside_scope_root_is_not_contained() -> Result<(), String> {
    let fixture = Fixture::new("local-outside");
    fixture.write("elsewhere/index.ts", "export {};\n");
    let project = json!({ "plugins": {
        "out": { "enabled": true, "source": "local", "specifier": "s", "path": "../../../elsewhere", "entry": "index.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::LoadFailed {
            error:
                "Plugin module must export a plugin object as default or named \"plugin\" export"
                    .to_owned()
        }
    );
    Ok(())
}

#[test]
fn entry_escaping_plugin_root_fails_with_loader_message() -> Result<(), String> {
    let fixture = Fixture::new("entry-escape");
    let project = json!({ "plugins": {
        "esc": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "../../x.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::LoadFailed {
            error: "Plugin entry for \"esc\" must be inside the plugin directory".to_owned()
        }
    );
    Ok(())
}

#[test]
fn non_ts_entry_fails_with_loader_extension_message() -> Result<(), String> {
    let fixture = Fixture::new("non-ts");
    let project = json!({ "plugins": {
        "js": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "index.js" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::LoadFailed {
            error: "Unsupported plugin entry extension \".js\". V1 plugins must use .ts entries."
                .to_owned()
        }
    );
    Ok(())
}

#[test]
fn readable_ts_entry_is_evaluated_and_active() -> Result<(), String> {
    let fixture = Fixture::new("ts-readable");
    fixture.write(
        "project/.mastracode/plugins/pkg/index.ts",
        "export const plugin = { id: \"t\" };\n",
    );
    let project = json!({ "plugins": {
        "t": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "index.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::Active {
            instructions: None,
            tool_names: vec![],
            skill_paths: vec![],
            command_paths: vec![],
        }
    );
    Ok(())
}

#[test]
fn missing_ts_entry_reports_enoent_with_the_resolved_path() -> Result<(), String> {
    let fixture = Fixture::new("ts-missing");
    let project = json!({ "plugins": {
        "t": { "enabled": true, "source": "local", "specifier": "s", "path": "missing", "entry": "index.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    let expected = fixture.scope_root(Scope::Project).join("missing/index.ts");
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::LoadFailed {
            error: format!(
                "ENOENT: no such file or directory, open '{}'",
                expected.display()
            )
        }
    );
    Ok(())
}

#[test]
fn directory_named_ts_fails_with_read_eisdir_without_a_path() -> Result<(), String> {
    let fixture = Fixture::new("ts-dir");
    let dir = fixture.scope_root(Scope::Project).join("pkg/index.ts");
    let _ = fs::create_dir_all(&dir);
    let project = json!({ "plugins": {
        "d": { "enabled": true, "source": "local", "specifier": "s", "path": "pkg", "entry": "index.ts" }
    }});
    let merged = merged(&json!({}), &project)?;
    assert_eq!(
        status_of(&merged[0], &fixture),
        PluginStatus::LoadFailed {
            error: "EISDIR: illegal operation on a directory, read".to_owned()
        }
    );
    Ok(())
}

#[test]
fn path_outside_root_is_reported_as_relative_to_scope_directory() -> Result<(), String> {
    let fixture = Fixture::new("scope-root");
    let scope: &Path = &fixture.scope_root(Scope::Global);
    let global = json!({ "plugins": {
        "g": { "enabled": true, "source": "local", "specifier": "s", "path": "absent", "entry": "index.ts" }
    }});
    let merged = merged(&global, &json!({}))?;
    assert_eq!(
        plugin_status(&merged[0], scope, &fixture.root.join("project")),
        PluginStatus::LoadFailed {
            error: format!(
                "ENOENT: no such file or directory, open '{}'",
                scope.join("absent/index.ts").display()
            )
        }
    );
    Ok(())
}
