//! Builtin mode packs and the pruning of saved references to packs that no longer exist
//! (`onboarding/packs.ts`).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::js::{Obj, entries, field, js_to_string, spread_into, string_value, truthy};
use crate::model::SettingsError;

/// A builtin mode pack with the description for each access kind (`onboarding/packs.ts`).
pub struct BuiltinPack {
    pub id: &'static str,
    pub provider_id: &'static str,
    pub name: &'static str,
    /// Description when the provider is reached through OAuth (`access === "oauth"`).
    pub oauth_description: &'static str,
    /// Description for every other access kind.
    pub apikey_description: &'static str,
    /// `(mode, model)` pairs in `build`, `plan`, `fast` order.
    pub models: [(&'static str, &'static str); 3],
}

impl BuiltinPack {
    pub fn description(&self, access: Option<&Value>) -> &'static str {
        if string_value(access) == Some("oauth") {
            self.oauth_description
        } else {
            self.apikey_description
        }
    }
}

pub const BUILTIN_MODE_PACKS: [BuiltinPack; 3] = [
    BuiltinPack {
        id: "anthropic",
        provider_id: "anthropic",
        name: "Anthropic",
        oauth_description: "All Anthropic models via Max subscription",
        apikey_description: "All Anthropic models via API key",
        models: [
            ("build", "anthropic/claude-fable-5"),
            ("plan", "anthropic/claude-fable-5"),
            ("fast", "anthropic/claude-haiku-4-5"),
        ],
    },
    BuiltinPack {
        id: "openai",
        provider_id: "openai",
        name: "OpenAI",
        oauth_description: "All OpenAI models via Codex subscription",
        apikey_description: "All OpenAI models via API key",
        models: [
            ("build", "openai/gpt-5.6-sol"),
            ("plan", "openai/gpt-5.6-sol"),
            ("fast", "openai/gpt-5.4-mini"),
        ],
    },
    BuiltinPack {
        id: "github-copilot",
        provider_id: "github-copilot",
        name: "GitHub Copilot",
        oauth_description: "GitHub Copilot subscription",
        apikey_description: "GitHub Copilot subscription",
        models: [
            ("build", "github-copilot/gpt-4.1"),
            ("plan", "github-copilot/gemini-2.5-pro"),
            ("fast", "github-copilot/grok-code-fast-1"),
        ],
    },
];

/// A mode pack as the picker and settings present it. `name` is `None` only for a saved custom
/// pack without a name, which the JS output leaves out.
pub struct ModePack {
    pub id: String,
    pub name: Option<Value>,
    pub description: String,
    pub models: Obj,
}

impl ModePack {
    pub fn to_json(&self) -> Value {
        let mut out = Obj::new();
        out.insert("id".to_owned(), Value::String(self.id.clone()));
        if let Some(name) = &self.name {
            out.insert("name".to_owned(), name.clone());
        }
        out.insert(
            "description".to_owned(),
            Value::String(self.description.clone()),
        );
        out.insert("models".to_owned(), Value::Object(self.models.clone()));
        Value::Object(out)
    }
}

fn builtin_mode_pack(pack: &BuiltinPack, access: Option<&Value>) -> ModePack {
    ModePack {
        id: pack.id.to_owned(),
        name: Some(Value::String(pack.name.to_owned())),
        description: pack.description(access).to_owned(),
        models: pack
            .models
            .iter()
            .map(|(mode, model)| ((*mode).to_owned(), Value::String((*model).to_owned())))
            .collect(),
    }
}

/// `getBuiltinModePack`: the provider id and the apikey-described pack.
pub fn get_builtin_mode_pack(pack_id: &str) -> Option<(&'static str, ModePack)> {
    let pack = BUILTIN_MODE_PACKS.iter().find(|p| p.id == pack_id)?;
    Some((pack.provider_id, builtin_mode_pack(pack, None)))
}

/// `listBuiltinModePacks`: every builtin pack with its apikey description.
pub fn list_builtin_mode_packs() -> Vec<ModePack> {
    BUILTIN_MODE_PACKS
        .iter()
        .map(|pack| builtin_mode_pack(pack, None))
        .collect()
}

/// A pack id is known when it is a builtin pack or a saved custom pack (`custom:<name>`).
pub fn is_known_mode_pack_id(pack_id: &str, saved_custom_packs: &[Value]) -> bool {
    if BUILTIN_MODE_PACKS.iter().any(|p| p.id == pack_id) {
        return true;
    }
    if !pack_id.starts_with("custom:") {
        return false;
    }
    saved_custom_packs.iter().any(|pack| {
        string_value(field(Some(pack), "name"))
            .is_some_and(|name| format!("custom:{name}") == pack_id)
    })
}

/// Drop fallback entries whose source or target pack no longer exists.
pub fn prune_unknown_mode_pack_fallbacks(fallbacks: &Obj, saved_custom_packs: &[Value]) -> Obj {
    let mut result = Obj::new();
    for (pack_id, fallback) in fallbacks {
        let known_target = string_value(Some(fallback))
            .is_some_and(|target| is_known_mode_pack_id(target, saved_custom_packs));
        if known_target && is_known_mode_pack_id(pack_id, saved_custom_packs) {
            result.insert(pack_id.clone(), fallback.clone());
        }
    }
    result
}

/// Drop account bindings for missing packs or for models the pack no longer uses.
pub fn prune_unknown_pack_account_preferences(
    preferences: &Obj,
    saved_custom_packs: &[Value],
    mode_pack_overrides: &Obj,
) -> Obj {
    let mut pack_models: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for pack in &BUILTIN_MODE_PACKS {
        // `{ ...pack.models, ...modePackOverrides[pack.id] }`: an override replaces the builtin model.
        let mut merged = Obj::new();
        for (mode, model) in pack.models {
            merged.insert(mode.to_string(), Value::String(model.to_string()));
        }
        spread_into(&mut merged, mode_pack_overrides.get(pack.id));
        let models = merged
            .values()
            .filter_map(|v| string_value(Some(v)).map(str::to_string))
            .collect();
        pack_models.insert(pack.id.to_string(), models);
    }
    for pack in saved_custom_packs {
        let Some(name) = string_value(field(Some(pack), "name")) else {
            continue;
        };
        let models = match field(Some(pack), "models") {
            Some(v @ (Value::Object(_) | Value::Array(_))) => entries(v)
                .into_iter()
                .filter_map(|(_, m)| string_value(Some(&m)).map(str::to_string))
                .collect(),
            _ => BTreeSet::new(),
        };
        pack_models.insert(format!("custom:{name}"), models);
    }
    let mut result = Obj::new();
    for (pack_id, model_preferences) in preferences {
        let Some(models) = pack_models.get(pack_id) else {
            continue;
        };
        let valid: Obj = entries(model_preferences)
            .into_iter()
            .filter(|(model_id, _)| models.contains(model_id))
            .collect();
        if !valid.is_empty() {
            result.insert(pack_id.clone(), Value::Object(valid));
        }
    }
    result
}

/// `getAvailableModePacks`: reachable builtin packs, saved custom packs, then the `custom` entry.
/// Fails where the JS reads a property of a `null` or missing `models`.
pub fn get_available_mode_packs(
    access: &Obj,
    saved_custom_packs: &[Value],
) -> Result<Vec<ModePack>, SettingsError> {
    let mut packs: Vec<ModePack> = BUILTIN_MODE_PACKS
        .iter()
        .filter_map(|pack| {
            let provider_access = access.get(pack.provider_id);
            truthy(provider_access).then(|| builtin_mode_pack(pack, provider_access))
        })
        .collect();
    for cp in saved_custom_packs {
        packs.push(saved_custom_pack(cp)?);
    }
    let custom_name = if saved_custom_packs.is_empty() {
        "Custom"
    } else {
        "New Custom"
    };
    packs.push(ModePack {
        id: "custom".to_owned(),
        name: Some(Value::String(custom_name.to_owned())),
        description: "Choose a model for each mode".to_owned(),
        models: ["build", "plan", "fast"]
            .into_iter()
            .map(|mode| (mode.to_owned(), Value::String(String::new())))
            .collect(),
    });
    Ok(packs)
}

pub(crate) fn saved_custom_pack(cp: &Value) -> Result<ModePack, SettingsError> {
    if matches!(cp, Value::Null) {
        return Err(SettingsError::TypeError(
            "cannot read properties of null (reading 'name')",
        ));
    }
    let name = field(Some(cp), "name").cloned();
    let models = field(Some(cp), "models");
    if matches!(models, None | Some(Value::Null)) {
        return Err(SettingsError::TypeError(
            "cannot read properties of undefined (reading 'build')",
        ));
    }
    // `cp.models[mode] ?? ""`
    let mut out = Obj::new();
    for mode in ["build", "plan", "fast"] {
        let value = match field(models, mode) {
            None | Some(Value::Null) => Value::String(String::new()),
            Some(v) => v.clone(),
        };
        out.insert(mode.to_owned(), value);
    }
    if let Some(memory) = string_value(field(models, "memory")).filter(|m| !m.is_empty()) {
        out.insert("memory".to_owned(), Value::String(memory.to_owned()));
    }
    Ok(ModePack {
        id: format!("custom:{}", js_to_string(name.as_ref())),
        name,
        description: "Saved custom pack".to_owned(),
        models: out,
    })
}

/// `resolveModePackFallbackChain`: follow `fallbacks` from `start_pack_id`, allowing one revisit.
pub fn resolve_mode_pack_fallback_chain(
    fallbacks: &Obj,
    start_pack_id: &str,
    saved_custom_packs: &[Value],
) -> Vec<String> {
    let mut chain = vec![start_pack_id.to_owned()];
    let mut revisit_used = false;
    let mut current = start_pack_id.to_owned();
    while let Some(next) = string_value(fallbacks.get(current.as_str())) {
        if !is_known_mode_pack_id(next, saved_custom_packs) {
            break;
        }
        if chain.iter().any(|id| id == next) {
            if revisit_used {
                break;
            }
            revisit_used = true;
        }
        chain.push(next.to_owned());
        current = next.to_owned();
    }
    chain
}
