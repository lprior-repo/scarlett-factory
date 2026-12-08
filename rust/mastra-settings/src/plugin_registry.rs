//! Plugin registry (`plugins.json`) parsing and global/project merge, mirroring
//! `@mastra/code-sdk/dist/plugins/registry.js` (`validatePluginRegistry`, `mergePluginRegistries`).

use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Global,
    Project,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Project => "project",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Local,
    Github,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginRecord {
    pub enabled: bool,
    pub source: Source,
    pub specifier: String,
    pub path: String,
    pub entry: String,
    pub ref_: Option<String>,
    pub version: Option<String>,
    /// Only string and boolean values survive validation, as in `validatePluginConfigValues`.
    pub config: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginRegistry {
    /// Insertion order of the JSON object is kept, as `Object.entries` does.
    pub plugins: Vec<(String, PluginRecord)>,
    /// Sorted, de-duplicated string ids.
    pub disabled_plugins: Vec<String>,
}

/// One merged record, after the project-over-global rule and the disabled-list rule.
#[derive(Debug, Clone, PartialEq)]
pub struct MergedPlugin {
    pub id: String,
    pub scope: Scope,
    pub record: PluginRecord,
    pub blocked: bool,
}

/// `loadPluginRegistry`: a missing file or unparsable JSON yields an empty registry.
pub fn load_registry_text(text: Option<&str>) -> PluginRegistry {
    text.and_then(|t| serde_json::from_str::<Value>(t).ok())
        .map(|raw| validate_registry(&raw))
        .unwrap_or_default()
}

/// `validatePluginRegistry`: malformed containers collapse to empty; malformed records are skipped.
pub fn validate_registry(raw: &Value) -> PluginRegistry {
    let Some(plugins) = raw.get("plugins").and_then(Value::as_object) else {
        return PluginRegistry::default();
    };
    let mut disabled_plugins: Vec<String> =
        match raw.get("disabledPlugins").and_then(Value::as_array) {
            Some(items) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            None => Vec::new(),
        };
    disabled_plugins.sort();
    disabled_plugins.dedup();

    let mut out = Vec::new();
    for (id, value) in plugins {
        if id.trim().is_empty() {
            continue;
        }
        let Some(record) = value.as_object().and_then(validate_record) else {
            continue;
        };
        out.push((id.clone(), record));
    }
    PluginRegistry {
        plugins: out,
        disabled_plugins,
    }
}

fn validate_record(record: &Map<String, Value>) -> Option<PluginRecord> {
    let enabled = record.get("enabled")?.as_bool()?;
    let source = match record.get("source")?.as_str()? {
        "local" => Source::Local,
        "github" => Source::Github,
        _ => return None,
    };
    let specifier = record.get("specifier")?.as_str()?.to_owned();
    let path = record.get("path")?.as_str()?.to_owned();
    let entry = record.get("entry")?.as_str()?.to_owned();
    let ref_ = record.get("ref").and_then(Value::as_str).map(str::to_owned);
    let version = record
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let config = record.get("config").and_then(Value::as_object).map(|raw| {
        raw.iter()
            .filter(|(key, value)| {
                !key.trim().is_empty() && (value.is_string() || value.is_boolean())
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    });
    Some(PluginRecord {
        enabled,
        source,
        specifier,
        path,
        entry,
        ref_,
        version,
        config,
    })
}

/// `mergePluginRegistries`: a project record replaces a global record with the same id, every
/// id in either disabled list is blocked, and the result sorts project first, then by id.
pub fn merge_registries(global: &PluginRegistry, project: &PluginRegistry) -> Vec<MergedPlugin> {
    let mut merged: Vec<MergedPlugin> = Vec::new();
    for (scope, registry) in [(Scope::Global, global), (Scope::Project, project)] {
        for (id, record) in &registry.plugins {
            let entry = MergedPlugin {
                id: id.clone(),
                scope,
                record: record.clone(),
                blocked: false,
            };
            match merged.iter_mut().find(|existing| existing.id == *id) {
                Some(slot) => *slot = entry,
                None => merged.push(entry),
            }
        }
    }
    for plugin in &mut merged {
        plugin.blocked = global
            .disabled_plugins
            .iter()
            .chain(project.disabled_plugins.iter())
            .any(|disabled| *disabled == plugin.id);
    }
    merged.sort_by(|a, b| {
        let scope_order = (a.scope != Scope::Project).cmp(&(b.scope != Scope::Project));
        scope_order.then_with(|| a.id.cmp(&b.id))
    });
    merged
}
