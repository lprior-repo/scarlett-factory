use serde_json::{Map, Value};

use crate::settings::js::{Obj, string_value};

const FALLBACK_OM_MODEL_ID: &str = "google/gemini-3.5-flash";

pub fn default_om_model_id() -> String {
    match std::env::var("DEFAULT_OM_MODEL_ID") {
        Ok(model_id) => model_id,
        Err(_) => FALLBACK_OM_MODEL_ID.to_owned(),
    }
}

pub struct OmPack {
    pub id: &'static str,
    pub provider_id: &'static str,
    pub name: &'static str,
    pub model_id: &'static str,
    pub oauth_description: &'static str,
    pub apikey_description: &'static str,
}

impl OmPack {
    pub fn description(&self, access: Option<&Value>) -> &'static str {
        if string_value(access) == Some("oauth") {
            self.oauth_description
        } else {
            self.apikey_description
        }
    }
}

pub const BUILTIN_OM_PACKS: [OmPack; 4] = [
    OmPack {
        id: "gemini",
        provider_id: "google",
        name: "Gemini Flash",
        model_id: "google/gemini-3.5-flash",
        oauth_description: "Via Google OAuth",
        apikey_description: "Via Google API key",
    },
    OmPack {
        id: "anthropic",
        provider_id: "anthropic",
        name: "Claude Haiku",
        model_id: "anthropic/claude-haiku-4-5",
        oauth_description: "Via Max subscription",
        apikey_description: "Via Anthropic API key",
    },
    OmPack {
        id: "openai",
        provider_id: "openai",
        name: "OpenAI Mini",
        model_id: "openai/gpt-6-luna",
        oauth_description: "Via Codex subscription",
        apikey_description: "Via OpenAI API key",
    },
    OmPack {
        id: "deepseek",
        provider_id: "deepseek",
        name: "DeepSeek",
        model_id: "deepseek/deepseek-v4-flash",
        oauth_description: "Via DeepSeek API key",
        apikey_description: "Via DeepSeek API key",
    },
];

pub struct OmPackChoice {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub model_id: String,
}

impl OmPackChoice {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".to_owned(), Value::String(self.id.to_owned()));
        out.insert("name".to_owned(), Value::String(self.name.to_owned()));
        out.insert(
            "description".to_owned(),
            Value::String(self.description.to_owned()),
        );
        out.insert("modelId".to_owned(), Value::String(self.model_id.clone()));
        Value::Object(out)
    }
}

fn normalize_om_provider_id(provider_id: &str) -> &str {
    if provider_id == "openai-codex" {
        "openai"
    } else {
        provider_id
    }
}

pub fn resolve_provider_om_default(
    provider_id: &str,
    fallback_model_id: Option<&str>,
) -> OmPackChoice {
    let normalized = normalize_om_provider_id(provider_id);
    if let Some(pack) = BUILTIN_OM_PACKS
        .iter()
        .find(|p| p.provider_id == normalized)
    {
        return OmPackChoice {
            id: pack.id,
            name: pack.name,
            description: pack.apikey_description,
            model_id: pack.model_id.to_owned(),
        };
    }
    let model_id = match fallback_model_id.filter(|m| !m.is_empty()) {
        Some(model) => model.to_owned(),
        None => default_om_model_id(),
    };
    OmPackChoice {
        id: "custom",
        name: "Custom",
        description: "Uses the selected provider model",
        model_id,
    }
}

pub fn to_memory_model_id(model_id: &str) -> &str {
    match model_id.strip_prefix("scarlettcode/") {
        Some(model_id) => model_id,
        None => model_id,
    }
}

fn resolve_auto_model_id(main_model_id: Option<&str>, google_usable: bool) -> Option<String> {
    if google_usable {
        let google = default_om_model_id();
        if !google.is_empty() {
            return Some(google);
        }
    }
    let main = main_model_id.filter(|m| !m.is_empty())?;
    let provider = match main.split('/').next() {
        Some(provider) => provider,
        None => "",
    };
    let pick = match provider {
        "google" => Some(default_om_model_id()).filter(|m| !m.is_empty()),
        "anthropic" => Some("anthropic/claude-haiku-4-5".to_owned()),
        "openai" | "openai-codex" => Some("openai/gpt-6-luna".to_owned()),
        "deepseek" => Some("deepseek/deepseek-v4-flash".to_owned()),
        _ => None,
    };
    Some(match pick {
        Some(pick) => pick,
        None => main.to_owned(),
    })
}

pub fn resolve_auto_om_model_id(
    current_model_id: Option<&str>,
    google_usable: Option<bool>,
) -> String {
    let google_usable = match google_usable {
        Some(usable) => usable,
        None => std::env::var("GOOGLE_GENERATIVE_AI_API_KEY").is_ok_and(|key| !key.is_empty()),
    };
    let Some(current) = current_model_id.filter(|m| !m.is_empty()) else {
        return match resolve_auto_model_id(None, google_usable) {
            Some(model_id) => model_id,
            None => default_om_model_id(),
        };
    };
    let memory_model_id = to_memory_model_id(current);
    match resolve_auto_model_id(Some(memory_model_id), google_usable) {
        Some(picked) if picked != memory_model_id => picked,
        _ => current.to_owned(),
    }
}

pub fn get_available_om_packs(access: &Obj) -> Vec<OmPackChoice> {
    let mut packs: Vec<OmPackChoice> = BUILTIN_OM_PACKS
        .iter()
        .filter_map(|pack| {
            let provider_access = access.get(pack.provider_id);
            provider_access
                .and_then(crate::non_empty_str)
                .is_some()
                .then(|| OmPackChoice {
                    id: pack.id,
                    name: pack.name,
                    description: pack.description(provider_access),
                    model_id: pack.model_id.to_owned(),
                })
        })
        .collect();
    packs.push(OmPackChoice {
        id: "custom",
        name: "Custom",
        description: "Choose any available model",
        model_id: String::new(),
    });
    packs
}

pub fn select_preferred_om_pack(
    access: &Obj,
    preferred_provider_id: Option<&str>,
) -> Option<OmPackChoice> {
    let available: Vec<OmPackChoice> = get_available_om_packs(access)
        .into_iter()
        .filter(|pack| pack.id != "custom")
        .collect();
    if let Some(preferred) = preferred_provider_id.filter(|p| !p.is_empty()) {
        let preferred_id = resolve_provider_om_default(preferred, None).id;
        if let Some(index) = available.iter().position(|pack| pack.id == preferred_id) {
            return available.into_iter().nth(index);
        }
    }
    let oauth_index = available.iter().position(|pack| {
        BUILTIN_OM_PACKS
            .iter()
            .find(|definition| definition.id == pack.id)
            .is_some_and(|definition| {
                string_value(access.get(definition.provider_id)) == Some("oauth")
            })
    });
    match oauth_index {
        Some(index) => available.into_iter().nth(index),
        None => available.into_iter().next(),
    }
}
