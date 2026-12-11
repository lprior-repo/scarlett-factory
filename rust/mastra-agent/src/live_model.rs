
use serde_json::{Map, Value};

pub const MODEL_PERSISTENCE_VERSION_KEY: &str = "modelPersistenceVersion";
const MODE_ID_KEY: &str = "currentModeId";
const LEGACY_PREFIX: &str = "modeModelId_";

#[derive(Debug, Clone, PartialEq)]
pub enum MetadataWrite {
    Set(&'static str, Value),
    Clear(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Migration {
    pub model: Option<String>,
    pub writes: Vec<MetadataWrite>,
}

fn truthy(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

fn string_of(metadata: &Map<String, Value>, key: &str) -> Option<String> {
    metadata.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn migrate_persisted_selection(
    metadata: &Map<String, Value>,
    mode_id: &str,
    valid_mode_ids: Option<&[String]>,
) -> Migration {
    let current = string_of(metadata, "currentModelId");
    let persisted_mode = string_of(metadata, MODE_ID_KEY);
    let mode = match persisted_mode {
        Some(mode) if valid_mode_ids.is_none_or(|ids| ids.contains(&mode)) => mode,
        _ => mode_id.to_owned(),
    };
    let legacy_model = string_of(metadata, &format!("{LEGACY_PREFIX}{mode}"));
    let legacy_keys: Vec<String> = metadata
        .keys()
        .filter(|key| key.starts_with(LEGACY_PREFIX))
        .cloned()
        .collect();
    let version = metadata.get(MODEL_PERSISTENCE_VERSION_KEY);
    let is_newer = version
        .and_then(Value::as_f64)
        .is_some_and(|version| version > 2.0);
    let is_single = version.and_then(Value::as_f64) == Some(2.0) || is_newer;
    let model = if is_single {
        current.clone()
    } else {
        legacy_model.or_else(|| current.clone())
    };
    let model = truthy(model);

    if is_newer || (is_single && legacy_keys.is_empty()) {
        return Migration {
            model,
            writes: Vec::new(),
        };
    }
    if model.is_none() && legacy_keys.is_empty() {
        return Migration {
            model: None,
            writes: Vec::new(),
        };
    }
    let mut writes = Vec::new();
    if let Some(model) = &model {
        writes.push(MetadataWrite::Set(
            "currentModelId",
            Value::String(model.clone()),
        ));
    }
    writes.extend(legacy_keys.into_iter().map(MetadataWrite::Clear));
    writes.push(MetadataWrite::Set(
        MODEL_PERSISTENCE_VERSION_KEY,
        Value::from(2),
    ));
    Migration { model, writes }
}

pub fn hydrated_live_model(
    previous: &str,
    persisted: Option<&str>,
    mode_default: Option<&str>,
) -> String {
    persisted
        .filter(|model| !model.is_empty())
        .or(mode_default.filter(|model| !model.is_empty()))
        .unwrap_or(previous)
        .to_owned()
}

pub fn seeded_model(
    preserve_startup: bool,
    live_model: &str,
    host_default: &str,
    mode_default: Option<&str>,
) -> Option<String> {
    let base = if preserve_startup {
        live_model
    } else {
        host_default
    };
    truthy(Some(base.to_owned())).or_else(|| truthy(mode_default.map(str::to_owned)))
}

pub trait LiveModelPort {
    fn live_model_id(&self, session_id: &str) -> Option<String>;
}

pub fn live_session_model(port: &impl LiveModelPort, session_id: Option<&str>) -> Option<String> {
    let id = session_id.filter(|id| !id.is_empty())?;
    truthy(port.live_model_id(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn version_two_uses_current_model_without_legacy_keys() {
        let m = migrate_persisted_selection(
            &meta(json!({"modelPersistenceVersion":2,"currentModelId":"a/b"})),
            "build",
            None,
        );
        assert_eq!(m.model.as_deref(), Some("a/b"));
        assert!(m.writes.is_empty());
    }

    #[test]
    fn legacy_mode_key_wins_and_is_migrated() {
        let m = migrate_persisted_selection(
            &meta(
                json!({"currentModelId":"old/x","modeModelId_build":"new/y","modeModelId_plan":"z/q"}),
            ),
            "build",
            None,
        );
        assert_eq!(m.model.as_deref(), Some("new/y"));
        assert!(
            m.writes
                .contains(&MetadataWrite::Set("currentModelId", json!("new/y")))
        );
        assert!(
            m.writes
                .contains(&MetadataWrite::Clear("modeModelId_plan".into()))
        );
        assert_eq!(
            m.writes.last(),
            Some(&MetadataWrite::Set(MODEL_PERSISTENCE_VERSION_KEY, json!(2)))
        );
    }

    #[test]
    fn empty_selection_without_legacy_keys_writes_nothing() {
        let m = migrate_persisted_selection(&meta(json!({"currentModelId":""})), "build", None);
        assert_eq!(m.model, None);
        assert!(m.writes.is_empty());
    }

    #[test]
    fn hydrate_keeps_previous_when_nothing_persisted_or_defaulted() {
        assert_eq!(hydrated_live_model("keep/me", None, Some("")), "keep/me");
        assert_eq!(
            hydrated_live_model("keep/me", None, Some("mode/d")),
            "mode/d"
        );
    }

    #[test]
    fn route_read_drops_empty_session_and_empty_model() {
        struct Port(&'static str);
        impl LiveModelPort for Port {
            fn live_model_id(&self, _: &str) -> Option<String> {
                Some(self.0.to_owned())
            }
        }
        assert_eq!(live_session_model(&Port(""), Some("s")), None);
        assert_eq!(live_session_model(&Port("m/x"), Some("")), None);
        assert_eq!(
            live_session_model(&Port("m/x"), Some("s")).as_deref(),
            Some("m/x")
        );
    }
}
