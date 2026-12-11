use std::borrow::Borrow;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredModelSelection<'a> {
    DefaultPack,
    NamedPack(&'a str),
    SingleModel,
}

pub fn parse_stored_model_selection(value: &Value) -> Option<StoredModelSelection<'_>> {
    match value.get("kind")?.as_str()? {
        "default" => Some(StoredModelSelection::DefaultPack),
        "pack" => value
            .get("packId")?
            .as_str()
            .filter(|id| !id.is_empty())
            .map(StoredModelSelection::NamedPack),
        "model" => Some(StoredModelSelection::SingleModel),
        _ => None,
    }
}

pub fn resolve_model_selection<'a>(
    packs: &'a [Value],
    default_pack_id: Option<&str>,
    stored: Option<StoredModelSelection<'_>>,
    session_model_id: Option<&str>,
) -> Option<&'a Value> {
    let default = || find_model_pack(packs, default_pack_id);
    match stored {
        None => default().filter(|pack| {
            pack.get("models")
                .and_then(|models| models.get(0))
                .and_then(|model| model.get("modelId"))
                .and_then(Value::as_str)
                == session_model_id
        }),
        Some(StoredModelSelection::SingleModel) => None,
        Some(StoredModelSelection::DefaultPack) => default(),
        Some(StoredModelSelection::NamedPack(id)) => {
            find_model_pack(packs, Some(id)).or_else(default)
        }
    }
}

pub fn find_model_pack<T: Borrow<Value>>(
    packs: impl IntoIterator<Item = T>,
    id: Option<&str>,
) -> Option<T> {
    packs
        .into_iter()
        .find(|pack| match pack.borrow().get("id") {
            Some(Value::Null) => id.is_none(),
            Some(Value::String(pack_id)) => Some(pack_id.as_str()) == id,
            _ => false,
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectModelScope {
    Factory,
    User,
    Hybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelContext {
    InteractiveSession,
    WorkItemRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialScope {
    Factory,
    User,
}

impl ProjectModelScope {
    pub const fn effective(self, context: ModelContext) -> CredentialScope {
        match (self, context) {
            (Self::Factory, _) | (Self::Hybrid, ModelContext::WorkItemRun) => {
                CredentialScope::Factory
            }
            (Self::User, _) | (Self::Hybrid, ModelContext::InteractiveSession) => {
                CredentialScope::User
            }
        }
    }
}
