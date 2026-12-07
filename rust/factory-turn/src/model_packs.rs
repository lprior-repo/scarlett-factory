//! Model packs: stored model selection, pack resolution, legacy pack set and
//! default-model rewrite. Port of the pack logic in
//! `packages/_internals/factory-contract/dist/index.js` (`model-packs.js`
//! re-exports it). Values stay `serde_json::Value` so replay compares the
//! exact JSON the original emits (absent keys stay absent).

use serde_json::{Map, Value, json};

pub const FACTORY_MODEL_SELECTION_SETTING: &str = "factoryModelSelection";
pub const LEGACY_MODEL_PACK_ID: &str = "default";
pub const LEGACY_MODEL_PACK_NAME: &str = "Default";
pub const DEFAULT_THINKING_LEVEL: &str = "medium";
pub const MODEL_PACK_MODELS_MAX: usize = 4;
pub const MODEL_PACKS_MAX: usize = 8;
pub const MODEL_PACK_NAME_MAX: usize = 40;
pub const MODEL_THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];
const MODEL_ID_MAX_UTF16: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackModel {
    pub model_id: String,
    pub thinking_level: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelPack {
    pub id: String,
    pub name: String,
    pub models: Vec<PackModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelPackSet {
    pub model_packs: Vec<ModelPack>,
    pub default_model_pack_id: Option<String>,
}

/// A stored per-session selection (`factoryModelSelection` thread setting).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredModelSelection {
    Default,
    Pack { pack_id: String },
    Model,
}

/// A client model-selection request body (zod `modelSelectionRequestSchema`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSelectionRequest {
    Default,
    Pack {
        pack_id: String,
    },
    Model {
        model_id: String,
        thinking_level: Option<String>,
    },
}

impl ModelPackSet {
    pub fn empty() -> Self {
        Self::default()
    }

    /// The original JSON shape: `{ modelPacks, defaultModelPackId }`.
    pub fn to_value(&self) -> Value {
        json!({
            "modelPacks": self.model_packs.iter().map(ModelPack::to_value).collect::<Vec<_>>(),
            "defaultModelPackId": self.default_model_pack_id,
        })
    }
}

impl ModelPack {
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "models": self.models.iter().map(PackModel::to_value).collect::<Vec<_>>(),
        })
    }
}

impl PackModel {
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("modelId".into(), Value::String(self.model_id.clone()));
        if let Some(level) = &self.thinking_level {
            map.insert("thinkingLevel".into(), Value::String(level.clone()));
        }
        Value::Object(map)
    }
}

impl StoredModelSelection {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Default => json!({ "kind": "default" }),
            Self::Pack { pack_id } => json!({ "kind": "pack", "packId": pack_id }),
            Self::Model => json!({ "kind": "model" }),
        }
    }
}

impl ModelSelectionRequest {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Default => json!({ "kind": "default" }),
            Self::Pack { pack_id } => json!({ "kind": "pack", "packId": pack_id }),
            Self::Model {
                model_id,
                thinking_level,
            } => {
                let mut map = Map::new();
                map.insert("kind".into(), Value::String("model".into()));
                map.insert("modelId".into(), Value::String(model_id.clone()));
                if let Some(level) = thinking_level {
                    map.insert("thinkingLevel".into(), Value::String(level.clone()));
                }
                Value::Object(map)
            }
        }
    }
}

/// The default pack: the one whose id equals `defaultModelPackId`.
pub fn default_model_pack(set: &ModelPackSet) -> Option<&ModelPack> {
    let default_id = set.default_model_pack_id.as_deref()?;
    set.model_packs.iter().find(|pack| pack.id == default_id)
}

/// Parse a stored selection. Unknown kinds, a non-object value, or an empty
/// `packId` yield `None`; extra keys are ignored (zod strips them).
pub fn parse_stored_model_selection(value: &Value) -> Option<StoredModelSelection> {
    let object = value.as_object()?;
    match object.get("kind")?.as_str()? {
        "default" => Some(StoredModelSelection::Default),
        "model" => Some(StoredModelSelection::Model),
        "pack" => Some(StoredModelSelection::Pack {
            pack_id: non_empty_string(object.get("packId"))?,
        }),
        _ => None,
    }
}

/// Resolve which pack a request runs on. With no stored selection, the default
/// pack applies only while its first model is the session's current model.
pub fn resolve_model_selection<'a>(
    set: &'a ModelPackSet,
    stored: Option<&StoredModelSelection>,
    session_model_id: Option<&str>,
) -> Option<&'a ModelPack> {
    let default_pack = default_model_pack(set);
    let Some(stored) = stored else {
        let first_model = default_pack.and_then(|pack| pack.models.first());
        let first_matches = first_model.map(|model| model.model_id.as_str()) == session_model_id;
        return default_pack.filter(|_| first_matches);
    };
    match stored {
        StoredModelSelection::Model => None,
        StoredModelSelection::Default => default_pack,
        StoredModelSelection::Pack { pack_id } => set
            .model_packs
            .iter()
            .find(|pack| &pack.id == pack_id)
            .or(default_pack),
    }
}

/// A one-pack set built from a bare model, or the empty set for no model.
pub fn legacy_model_pack_set(model_id: Option<&str>, thinking_level: Option<&str>) -> ModelPackSet {
    match model_id {
        Some(model_id) if !model_id.is_empty() => ModelPackSet {
            model_packs: vec![ModelPack {
                id: LEGACY_MODEL_PACK_ID.into(),
                name: LEGACY_MODEL_PACK_NAME.into(),
                models: vec![PackModel {
                    model_id: model_id.into(),
                    thinking_level: thinking_level.map(str::to_owned),
                }],
            }],
            default_model_pack_id: Some(LEGACY_MODEL_PACK_ID.into()),
        },
        _ => ModelPackSet::empty(),
    }
}

/// Make `model_id` the default pack's first model, keeping its thinking level
/// (or `new_pack_thinking_level`) and dropping any other copy of it.
pub fn with_default_model(
    set: &ModelPackSet,
    model_id: &str,
    new_pack_thinking_level: Option<&str>,
) -> ModelPackSet {
    let Some(pack) = default_model_pack(set) else {
        return legacy_model_pack_set(Some(model_id), new_pack_thinking_level);
    };
    let first = pack.models.first();
    let first_level = first
        .and_then(|model| model.thinking_level.clone())
        .or_else(|| new_pack_thinking_level.map(str::to_owned));
    let mut models = vec![PackModel {
        model_id: model_id.into(),
        thinking_level: first_level,
    }];
    models.extend(
        pack.models
            .iter()
            .skip(1)
            .filter(|model| model.model_id != model_id)
            .cloned(),
    );
    ModelPackSet {
        model_packs: set
            .model_packs
            .iter()
            .map(|candidate| {
                if candidate.id == pack.id {
                    ModelPack {
                        id: candidate.id.clone(),
                        name: candidate.name.clone(),
                        models: models.clone(),
                    }
                } else {
                    candidate.clone()
                }
            })
            .collect(),
        default_model_pack_id: set.default_model_pack_id.clone(),
    }
}

/// Parse a client model-selection body (zod `modelSelectionRequestSchema`).
pub fn parse_model_selection_request(value: &Value) -> Option<ModelSelectionRequest> {
    let object = value.as_object()?;
    match object.get("kind")?.as_str()? {
        "default" => Some(ModelSelectionRequest::Default),
        "pack" => Some(ModelSelectionRequest::Pack {
            pack_id: non_empty_string(object.get("packId"))?,
        }),
        "model" => {
            let model_id = parse_model_id(object.get("modelId")?.as_str()?)?;
            let thinking_level = match object.get("thinkingLevel") {
                None => None,
                Some(Value::String(level)) if MODEL_THINKING_LEVELS.contains(&level.as_str()) => {
                    Some(level.clone())
                }
                Some(_) => return None,
            };
            Some(ModelSelectionRequest::Model {
                model_id,
                thinking_level,
            })
        }
        _ => None,
    }
}

/// Trim, then accept `provider/model`: the provider is non-empty and free of
/// whitespace, the model starts with a non-space character, ends with one, and
/// has no line terminators. At most 256 UTF-16 units. Returns the trimmed id.
pub fn parse_model_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(js_is_space);
    if trimmed.encode_utf16().count() > MODEL_ID_MAX_UTF16 {
        return None;
    }
    let (provider, model) = trimmed.split_once('/')?;
    if provider.is_empty() || provider.chars().any(js_is_space) {
        return None;
    }
    let mut chars = model.chars();
    if js_is_space(chars.next()?) {
        return None;
    }
    let tail = chars.as_str();
    if tail.chars().last().is_some_and(js_is_space) || tail.chars().any(is_line_terminator) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn non_empty_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// JavaScript `\s`, which is also what `String.prototype.trim` strips.
pub(crate) fn js_is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Line terminators a JavaScript regex `.` does not match.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}
