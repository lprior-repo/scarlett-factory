//! Builtin mode packs and the pruning of saved references to packs that no longer exist
//! (`onboarding/packs.ts`).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::js::{Obj, entries, field, spread_into, string_value};

/// A builtin mode pack. `description` is the apikey variant, the only one settings use.
pub struct BuiltinPack {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// `(mode, model)` pairs in `build`, `plan`, `fast` order.
    pub models: [(&'static str, &'static str); 3],
}

pub const BUILTIN_MODE_PACKS: [BuiltinPack; 3] = [
    BuiltinPack {
        id: "anthropic",
        name: "Anthropic",
        description: "All Anthropic models via API key",
        models: [
            ("build", "anthropic/claude-fable-5"),
            ("plan", "anthropic/claude-fable-5"),
            ("fast", "anthropic/claude-haiku-4-5"),
        ],
    },
    BuiltinPack {
        id: "openai",
        name: "OpenAI",
        description: "All OpenAI models via API key",
        models: [
            ("build", "openai/gpt-5.6-sol"),
            ("plan", "openai/gpt-5.6-sol"),
            ("fast", "openai/gpt-5.4-mini"),
        ],
    },
    BuiltinPack {
        id: "github-copilot",
        name: "GitHub Copilot",
        description: "GitHub Copilot subscription",
        models: [
            ("build", "github-copilot/gpt-4.1"),
            ("plan", "github-copilot/gemini-2.5-pro"),
            ("fast", "github-copilot/grok-code-fast-1"),
        ],
    },
];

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
