//! Plugin registry (`plugins.json`) parsing and global/project merge, mirroring
//! `@mastra/code-sdk/dist/plugins/registry.js` (`validatePluginRegistry`, `mergePluginRegistries`).

use icu_collator::{Collator, CollatorBorrowed};
use icu_provider::DataError;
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
    /// Same order as `Object.entries` on the validated object: array-index keys ascending, then
    /// the rest in insertion order.
    pub plugins: Vec<(String, PluginRecord)>,
    /// Sorted, de-duplicated string ids (membership only is observable).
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

    let plugins = js_entry_order(plugins)
        .into_iter()
        .filter(|(id, _)| !is_js_blank(id) && id.as_str() != "__proto__")
        .filter_map(|(id, value)| {
            let record = value.as_object().and_then(validate_record)?;
            Some((id.clone(), record))
        })
        .collect();
    PluginRegistry {
        plugins,
        disabled_plugins,
    }
}

/// `Object.entries` order: canonical array-index keys (integers below 2^32 - 1) ascending, then
/// every other key in insertion order.
fn js_entry_order(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indexed: Vec<(u32, &String, &Value)> = Vec::new();
    let mut named: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in map {
        match canonical_index(key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(named)
        .collect()
}

fn canonical_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

/// `s.trim().length === 0` in JavaScript: the string holds only ECMAScript WhiteSpace and
/// LineTerminator code points. Rust's `char::is_whitespace` differs (it has U+0085 and not U+FEFF).
fn is_js_blank(s: &str) -> bool {
    s.chars().all(|c| {
        matches!(
            c,
            '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200A}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
    })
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
            .filter(|(key, value)| !is_js_blank(key) && (value.is_string() || value.is_boolean()))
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

/// The ICU root collator that `String.prototype.localeCompare` uses under Node 24 (ICU 78.2,
/// CLDR 48) with default options. Pinned against Node in `rust/parity/collation-vectors.jsonl`.
pub fn id_collator() -> Result<CollatorBorrowed<'static>, DataError> {
    Collator::try_new(Default::default(), Default::default())
}

/// `mergePluginRegistries`: a project record replaces a global record with the same id, every
/// id in either disabled list is blocked, and the result sorts project first, then by id under
/// `localeCompare` (stable, so canonically equal ids keep merge order).
pub fn merge_registries(
    global: &PluginRegistry,
    project: &PluginRegistry,
) -> Result<Vec<MergedPlugin>, DataError> {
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
    let collator = id_collator()?;
    merged.sort_by(|a, b| {
        let scope_order = (a.scope != Scope::Project).cmp(&(b.scope != Scope::Project));
        scope_order.then_with(|| collator.compare(&a.id, &b.id))
    });
    Ok(merged)
}
