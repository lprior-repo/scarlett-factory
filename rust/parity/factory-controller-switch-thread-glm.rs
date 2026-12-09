use serde_json::{Map, Value, json};

const PERSISTENCE_VERSION_KEY: &str = "modelPersistenceVersion";
const CURRENT_MODEL_KEY: &str = "currentModelId";
const THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("agent controller \"{0}\" not found")]
    ControllerNotFound(String),
    #[error(
        "No session \"{0}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    )]
    SessionNotStarted(String),
    #[error("Session not found")]
    SessionNotFound,
    #[error("Thread not found: {0}")]
    ThreadNotFound(String),
    #[error("error switching controller thread")]
    Storage,
}
impl Refusal {
    pub fn status(&self) -> u16 {
        match self {
            Self::ControllerNotFound(_) | Self::SessionNotStarted(_) | Self::SessionNotFound => 404,
            Self::ThreadNotFound(_) | Self::Storage => 500,
        }
    }

    pub fn body(self) -> Value {
        match self {
            Self::ControllerNotFound(id) => {
                json!({ "error": format!("agent controller \"{id}\" not found") })
            }
            Self::SessionNotStarted(id) => json!({
                "error": format!(
                    "No session \"{id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
                )
            }),
            Self::SessionNotFound => json!({ "error": "Session not found" }),
            Self::ThreadNotFound(id) => json!({ "error": format!("Thread not found: {id}") }),
            Self::Storage => json!({ "error": "error switching controller thread" }),
        }
    }
}

impl From<sqlx::Error> for Refusal {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub id: String,
    pub resource_id: String,
    pub metadata: Map<String, Value>,
}

pub fn owned(thread: Option<&Thread>, resource: &str) -> bool {
    thread.is_some_and(|thread| thread.resource_id == resource)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub previous: Option<String>,
    pub target: Option<String>,
    pub cold: bool,
}

pub fn select(
    previous: Option<&str>,
    thread_id: &str,
    recoverable: Option<&Thread>,
) -> Result<Selection, Refusal> {
    if let Some(current) = previous
        && current == thread_id
    {
        return Ok(Selection {
            previous: Some(current.to_owned()),
            target: None,
            cold: false,
        });
    }
    if previous.is_none() && recoverable.is_none() {
        return Err(Refusal::SessionNotStarted(String::new()));
    }
    Ok(Selection {
        previous: previous.map(str::to_owned),
        target: Some(thread_id.to_owned()),
        cold: previous.is_none(),
    })
}

pub fn legacy_model_keys(metadata: &Map<String, Value>) -> Vec<String> {
    metadata
        .iter()
        .filter(|(key, value)| key.starts_with("modeModelId_") && !value.is_null())
        .map(|(key, _)| key.to_owned())
        .collect()
}

fn text<'a>(metadata: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    metadata.get(key).and_then(Value::as_str)
}

#[derive(Debug, Default, PartialEq)]
pub struct Migration {
    pub model_id: Option<String>,
    pub legacy_keys: Vec<String>,
}

pub fn migration(metadata: &Map<String, Value>) -> Migration {
    let current = text(metadata, CURRENT_MODEL_KEY).map(str::to_owned);
    let legacy_keys = legacy_model_keys(metadata);
    let single = metadata
        .get(PERSISTENCE_VERSION_KEY)
        .and_then(Value::as_f64)
        .is_some_and(|version| version >= 2.0);
    let model_id = if single {
        current
    } else {
        legacy_keys
            .iter()
            .find_map(|key| text(metadata, key))
            .or(current.as_deref())
            .map(str::to_owned)
    };
    Migration {
        model_id,
        legacy_keys,
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Hydrated {
    pub model_id: Option<String>,
    pub thinking_level: Option<String>,
}

pub fn hydrate(metadata: &Map<String, Value>) -> Hydrated {
    Hydrated {
        model_id: migration(metadata).model_id,
        thinking_level: text(metadata, "thinkingLevel")
            .filter(|level| THINKING_LEVELS.contains(level))
            .map(str::to_owned),
    }
}

#[derive(Debug, PartialEq)]
pub enum Write {
    Set { key: String, value: Value },
    Delete { key: String },
}

pub fn writes(metadata: &Map<String, Value>) -> Vec<Write> {
    let mut writes = Vec::new();
    let migration = migration(metadata);
    let version = metadata
        .get(PERSISTENCE_VERSION_KEY)
        .and_then(Value::as_f64);
    let newer = version.is_some_and(|version| version > 2.0);
    let single = version.is_some_and(|version| version == 2.0);
    let clean = newer || (single && migration.legacy_keys.is_empty());
    if !clean && (migration.model_id.is_some() || !migration.legacy_keys.is_empty()) {
        if let Some(model) = &migration.model_id {
            writes.push(Write::Set {
                key: CURRENT_MODEL_KEY.to_owned(),
                value: json!(model),
            });
        }
        for key in &migration.legacy_keys {
            writes.push(Write::Delete { key: key.clone() });
        }
        writes.push(Write::Set {
            key: PERSISTENCE_VERSION_KEY.to_owned(),
            value: json!(2),
        });
    }
    for (key, default) in [
        ("observationThreshold", 30_000u32),
        ("reflectionThreshold", 40_000u32),
    ] {
        if !metadata.get(key).is_some_and(Value::is_number) {
            writes.push(Write::Set {
                key: key.to_owned(),
                value: json!(default),
            });
        }
    }
    writes
}

pub fn overlay(base: &Map<String, Value>, derived: &Map<String, Value>) -> Map<String, Value> {
    let mut state = base.clone();
    for key in THREAD_DERIVED_STATE_KEYS {
        match derived.get(key) {
            Some(value) => {
                state.shift_remove(key);
                state.insert(key.to_owned(), value.clone());
            }
            None => {
                state.shift_remove(key);
            }
        }
    }
    for key in derived.keys().filter(|key| is_subagent_model_key(key)) {
        if let Some(value) = derived.get(key) {
            state.shift_remove(key);
            state.insert(key.clone(), value.clone());
        }
    }
    state
}

#[derive(Debug, Default, PartialEq)]
pub struct Events {
    pub state_changed: Vec<Value>,
    pub mode_changed: Option<Value>,
    pub model_changed: Option<Value>,
    pub thread_changed: Value,
}

pub fn events(
    previous: Option<&str>,
    thread: &Thread,
    base: &Map<String, Value>,
    previous_derived: &Map<String, Value>,
    model: Option<&str>,
    mode: &str,
    known_modes: &[&str],
) -> Events {
    let metadata = &thread.metadata;
    let mut derived = Map::new();
    let mut state_changed = Vec::new();
    let mut mode_changed = None;
    let mut model_changed = None;
    if let Some(reset) = changed_keys(&overlay(base, previous_derived), &overlay(base, &derived)) {
        state_changed.push(changed(&overlay(base, &derived), &reset));
    }
    let hydrated_mode = text(metadata, "currentModeId").filter(|id| known_modes.contains(id));
    if hydrated_mode.is_some_and(|id| id != mode) {
        mode_changed = Some(json!({
            "type": "mode_changed",
            "modeId": hydrated_mode,
            "previousModeId": mode,
        }));
    }
    let mut thresholds = Vec::new();
    for key in ["observationThreshold", "reflectionThreshold"] {
        if let Some(value) = metadata.get(key).filter(|value| value.is_number()) {
            derived.insert(key.to_owned(), value.clone());
            thresholds.push(key.to_owned());
        }
    }
    if !thresholds.is_empty() {
        state_changed.push(changed(&overlay(base, &derived), &thresholds));
    }
    let hydrated = hydrate(metadata);
    if let Some(level) = &hydrated.thinking_level {
        derived.insert("thinkingLevel".to_owned(), json!(level));
        state_changed.push(changed(
            &overlay(base, &derived),
            &["thinkingLevel".to_owned()],
        ));
    }
    if hydrated
        .model_id
        .as_deref()
        .is_some_and(|next| Some(next) != model)
    {
        model_changed = Some(json!({
            "type": "model_changed",
            "modelId": hydrated.model_id,
            "thinkingLevel": hydrated.thinking_level,
        }));
    }
    Events {
        state_changed,
        mode_changed,
        model_changed,
        thread_changed: json!({
            "type": "thread_changed",
            "threadId": thread.id,
            "previousThreadId": previous,
        }),
    }
}

const THREAD_DERIVED_STATE_KEYS: [&str; 9] = [
    "observerModelId",
    "reflectorModelId",
    "observerModelSelection",
    "reflectorModelSelection",
    "observationThreshold",
    "reflectionThreshold",
    "thinkingLevel",
    "notifications",
    "permissionRules",
];

fn is_subagent_model_key(key: &str) -> bool {
    key == "subagentModelId" || key.starts_with("subagentModelId_")
}

fn changed(state: &Map<String, Value>, keys: &[String]) -> Value {
    let mut ordered = state.clone();
    for key in keys {
        if let Some(value) = state.get(key) {
            ordered.shift_remove(key);
            ordered.insert(key.clone(), value.clone());
        }
    }
    json!({ "type": "state_changed", "state": ordered, "changedKeys": keys })
}

fn changed_keys(before: &Map<String, Value>, after: &Map<String, Value>) -> Option<Vec<String>> {
    let keys: Vec<String> = THREAD_DERIVED_STATE_KEYS
        .iter()
        .copied()
        .chain(
            after
                .keys()
                .map(String::as_str)
                .filter(|key| is_subagent_model_key(key)),
        )
        .filter(|key| before.get(*key) != after.get(*key))
        .map(|key| key.to_owned())
        .collect();
    (!keys.is_empty()).then_some(keys)
}
