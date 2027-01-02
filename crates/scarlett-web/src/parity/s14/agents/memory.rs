use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ModelRef {
    pub provider: String,
    pub name: String,
}

impl ModelRef {
    fn joined(&self) -> Option<Value> {
        (!self.provider.is_empty() && !self.name.is_empty())
            .then(|| json!(format!("{}/{}", self.provider, self.name)))
    }

    fn split(value: &Value) -> Self {
        match value
            .as_str()
            .and_then(|id| id.split_once('/'))
            .filter(|(provider, name)| !provider.is_empty() && !name.is_empty())
        {
            Some((provider, name)) => Self {
                provider: provider.into(),
                name: name.into(),
            },
            None => Self::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Limit {
    Off,
    On(f64),
}

impl Limit {
    fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(false) => Some(Self::Off),
            value => value.as_f64().map(Self::On),
        }
    }

    fn write(self) -> Value {
        match self {
            Self::Off => json!(false),
            Self::On(number) => number_value(number),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Observer {
    pub model: ModelRef,
    pub message_tokens: Option<f64>,
    pub max_tokens_per_batch: Option<f64>,
    pub buffer_tokens: Option<Limit>,
    pub buffer_activation: Option<f64>,
    pub block_after: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reflector {
    pub model: ModelRef,
    pub observation_tokens: Option<f64>,
    pub block_after: Option<f64>,
    pub buffer_activation: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Observational {
    pub enabled: bool,
    pub model: ModelRef,
    pub scope: Option<String>,
    pub share_token_budget: Option<bool>,
    pub observer: Observer,
    pub reflector: Reflector,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Memory {
    pub enabled: bool,
    pub last_messages: Option<Limit>,
    pub semantic_recall: Option<bool>,
    pub read_only: Option<bool>,
    pub vector: Option<String>,
    pub embedder: Option<String>,
    pub observational: Observational,
}

pub(super) fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        match serde_json::from_str(&format!("{number:.0}")) {
            Ok(value) => value,
            Err(_) => json!(number),
        }
    } else {
        json!(number)
    }
}

static NULL: Value = Value::Null;

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value.get(key) {
        Some(value) => value,
        None => &NULL,
    }
}

fn compact(entries: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> Value {
    Value::Object(Map::from_iter(
        entries
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_owned(), value?))),
    ))
}

fn set(value: Option<f64>) -> Option<f64> {
    value.filter(|number| *number != 0.0)
}

impl Observational {
    fn read(raw: &Value) -> Self {
        if !(raw.is_object() || raw == &Value::Bool(true)) {
            return Self::default();
        }
        let (watch, reflect) = (field(raw, "observation"), field(raw, "reflection"));
        Self {
            enabled: true,
            model: ModelRef::split(field(raw, "model")),
            scope: field(raw, "scope").as_str().map(str::to_owned),
            share_token_budget: field(raw, "shareTokenBudget").as_bool(),
            observer: Observer {
                model: ModelRef::split(field(watch, "model")),
                message_tokens: field(watch, "messageTokens").as_f64(),
                max_tokens_per_batch: field(watch, "maxTokensPerBatch").as_f64(),
                buffer_tokens: Limit::read(field(watch, "bufferTokens")),
                buffer_activation: field(watch, "bufferActivation").as_f64(),
                block_after: field(watch, "blockAfter").as_f64(),
            },
            reflector: Reflector {
                model: ModelRef::split(field(reflect, "model")),
                observation_tokens: field(reflect, "observationTokens").as_f64(),
                block_after: field(reflect, "blockAfter").as_f64(),
                buffer_activation: field(reflect, "bufferActivation").as_f64(),
            },
        }
    }

    fn write(&self) -> Option<Value> {
        if !self.enabled {
            return None;
        }
        let watch = &self.observer;
        let observation = (watch.model.joined().is_some()
            || set(watch.message_tokens).is_some()
            || set(watch.max_tokens_per_batch).is_some()
            || watch.buffer_tokens.is_some()
            || watch.buffer_activation.is_some()
            || watch.block_after.is_some())
        .then(|| {
            compact([
                ("model", watch.model.joined()),
                ("messageTokens", watch.message_tokens.map(number_value)),
                (
                    "maxTokensPerBatch",
                    watch.max_tokens_per_batch.map(number_value),
                ),
                ("bufferTokens", watch.buffer_tokens.map(Limit::write)),
                (
                    "bufferActivation",
                    watch.buffer_activation.map(number_value),
                ),
                ("blockAfter", watch.block_after.map(number_value)),
            ])
        });
        let reflect = &self.reflector;
        let reflection = (reflect.model.joined().is_some()
            || set(reflect.observation_tokens).is_some()
            || reflect.block_after.is_some()
            || reflect.buffer_activation.is_some())
        .then(|| {
            compact([
                ("model", reflect.model.joined()),
                (
                    "observationTokens",
                    reflect.observation_tokens.map(number_value),
                ),
                ("blockAfter", reflect.block_after.map(number_value)),
                (
                    "bufferActivation",
                    reflect.buffer_activation.map(number_value),
                ),
            ])
        });
        let configured = self.model.joined().is_some()
            || self.scope.is_some()
            || self.share_token_budget == Some(true)
            || observation.is_some()
            || reflection.is_some();
        Some(if configured {
            compact([
                ("model", self.model.joined()),
                ("scope", self.scope.clone().map(Value::from)),
                ("shareTokenBudget", self.share_token_budget.map(Value::from)),
                ("observation", observation),
                ("reflection", reflection),
            ])
        } else {
            json!(true)
        })
    }
}

impl Memory {
    pub(super) fn read(raw: &Value) -> Self {
        let config = match field(raw, "type").as_str() {
            Some("id") => return Self::default(),
            Some("inline") => field(raw, "config"),
            _ => raw,
        };
        let options = field(config, "options");
        if !options.is_object() {
            return Self::default();
        }
        let recall = field(options, "semanticRecall");
        Self {
            enabled: true,
            last_messages: Limit::read(field(options, "lastMessages")),
            semantic_recall: recall
                .as_bool()
                .or_else(|| recall.is_object().then_some(true)),
            read_only: field(options, "readOnly").as_bool(),
            vector: field(config, "vector").as_str().map(str::to_owned),
            embedder: field(config, "embedder").as_str().map(str::to_owned),
            observational: Observational::read(field(config, "observationalMemory")),
        }
    }

    pub(super) fn write(&self, creating: bool) -> Option<Value> {
        self.enabled.then(|| {
            let text = |value: &Option<String>| {
                value
                    .as_deref()
                    .filter(|text| !creating && !text.is_empty())
                    .map(Value::from)
            };
            compact([
                (
                    "options",
                    Some(compact([
                        ("lastMessages", self.last_messages.map(Limit::write)),
                        ("semanticRecall", self.semantic_recall.map(Value::from)),
                        ("readOnly", self.read_only.map(Value::from)),
                    ])),
                ),
                ("observationalMemory", self.observational.write()),
                ("vector", text(&self.vector)),
                ("embedder", text(&self.embedder)),
            ])
        })
    }

    pub(crate) fn set_history(&mut self, on: bool) {
        self.last_messages = Some(if on { Limit::On(40.0) } else { Limit::Off });
        if on {
            self.observational.enabled = false;
        }
    }

    pub(crate) fn set_observational(&mut self, on: bool) {
        self.observational.enabled = on;
        if on {
            self.last_messages = Some(Limit::Off);
        }
    }

    pub(crate) fn problem(&self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let blank = |value: &Option<String>| value.as_deref().is_none_or(str::is_empty);
        if self.semantic_recall == Some(true) && (blank(&self.vector) || blank(&self.embedder)) {
            return Some(
                "Semantic recall requires both vector and embedder to be configured".into(),
            );
        }
        if matches!(self.last_messages, Some(Limit::On(count)) if count < 1.0) {
            return Some("Message History must be at least 1".into());
        }
        let memory = &self.observational;
        if !memory.enabled {
            return None;
        }
        let (watch, reflect) = (&memory.observer, &memory.reflector);
        let buffer = watch.buffer_tokens.and_then(|limit| match limit {
            Limit::On(count) => Some(count),
            Limit::Off => None,
        });
        [
            ("Message Tokens", watch.message_tokens, 1.0, f64::MAX),
            (
                "Max Tokens Per Batch",
                watch.max_tokens_per_batch,
                1.0,
                f64::MAX,
            ),
            ("Buffer Tokens", buffer, 0.0, f64::MAX),
            ("Buffer Activation", watch.buffer_activation, 0.0, 1.0),
            ("Block After", watch.block_after, 0.0, f64::MAX),
            (
                "Observation Tokens",
                reflect.observation_tokens,
                1.0,
                f64::MAX,
            ),
            ("Block After", reflect.block_after, 0.0, f64::MAX),
            ("Buffer Activation", reflect.buffer_activation, 0.0, 1.0),
        ]
        .into_iter()
        .find(|(_, value, low, high)| value.is_some_and(|value| value < *low || value > *high))
        .map(|(label, _, low, high)| {
            if high == 1.0 {
                format!("{label} must be between 0 and 1")
            } else {
                format!("{label} must be at least {low}")
            }
        })
    }
}
