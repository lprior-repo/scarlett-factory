//! The display state a live session folds from its events: the token-usage accumulator and the
//! observational-memory progress that `GET /sessions/:id` serves. Mirrors the shipped controller's
//! `defaultDisplayState`, `addUsage` and the `om_*`, `usage_update` and thread cases of its reducer.

use serde_json::{Map, Number, Value, json};

/// Usage keys the accumulator adds when a step reports them, in the shipped order.
const OPTIONAL_USAGE_KEYS: [&str; 5] = [
    "reasoningTokens",
    "cachedInputTokens",
    "cacheCreationInputTokens",
    "cacheCreationInputTokens5m",
    "cacheCreationInputTokens1h",
];

/// The session's accumulated token usage, as `createEmptyTokenUsage` and `addUsage` shape it.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenUsage {
    values: Map<String, Value>,
}

impl Default for TokenUsage {
    fn default() -> Self {
        let values = [
            "promptTokens",
            "completionTokens",
            "totalTokens",
            "cachedInputTokens",
            "cacheCreationInputTokens",
        ]
        .into_iter()
        .map(|key| (key.to_owned(), json!(0)))
        .collect();
        Self { values }
    }
}

impl TokenUsage {
    /// Add one step's usage, as `addUsage` does: the three counts always, optional counts only
    /// when the step reports them, and `raw` replaced when present.
    fn add_step(&mut self, usage: &Value) {
        for key in ["promptTokens", "completionTokens", "totalTokens"] {
            self.add_count(key, usage.get(key).and_then(Value::as_f64).unwrap_or(0.0));
        }
        for key in OPTIONAL_USAGE_KEYS {
            if let Some(value) = usage.get(key).and_then(Value::as_f64) {
                self.add_count(key, value);
            }
        }
        if let Some(raw) = usage.get("raw").filter(|raw| !raw.is_null()) {
            self.values.insert("raw".to_owned(), raw.clone());
        }
    }

    fn add_count(&mut self, key: &str, value: f64) {
        let current = self.values.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        self.values
            .insert(key.to_owned(), js_number(current + value));
    }

    /// The accumulator as `GET` returns it.
    pub fn to_value(&self) -> Value {
        Value::Object(self.values.clone())
    }
}

/// Observational-memory progress, the fields `GET /sessions/:id` projects.
#[derive(Debug, Clone, PartialEq)]
pub struct OmProgress {
    status: &'static str,
    pending_tokens: f64,
    threshold: f64,
    threshold_percent: f64,
    observation_tokens: f64,
    reflection_threshold: f64,
    reflection_threshold_percent: f64,
    projected_message_removal: f64,
    reflection_input_tokens: f64,
    reflection_output_tokens: f64,
}

impl Default for OmProgress {
    fn default() -> Self {
        Self {
            status: "idle",
            pending_tokens: 0.0,
            threshold: 30_000.0,
            threshold_percent: 0.0,
            observation_tokens: 0.0,
            reflection_threshold: 40_000.0,
            reflection_threshold_percent: 0.0,
            projected_message_removal: 0.0,
            reflection_input_tokens: 0.0,
            reflection_output_tokens: 0.0,
        }
    }
}

impl OmProgress {
    /// The progress as the `omProgress` field of `GET /sessions/:id` reports it.
    pub fn to_value(&self) -> Value {
        let reflection_savings = self.reflection_input_tokens - self.reflection_output_tokens;
        json!({
            "status": self.status,
            "pendingTokens": js_number(self.pending_tokens),
            "threshold": js_number(self.threshold),
            "thresholdPercent": js_number(self.threshold_percent),
            "observationTokens": js_number(self.observation_tokens),
            "reflectionThreshold": js_number(self.reflection_threshold),
            "reflectionThresholdPercent": js_number(self.reflection_threshold_percent),
            "projectedMessageRemoval": js_number(self.projected_message_removal),
            "projectedReflectionSavings": js_number(reflection_savings.max(0.0)),
        })
    }
}

/// The display state one session accumulates from its events.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayState {
    token_usage: TokenUsage,
    om: OmProgress,
}

impl DisplayState {
    pub fn token_usage(&self) -> Value {
        self.token_usage.to_value()
    }

    pub fn om_progress(&self) -> Value {
        self.om.to_value()
    }

    /// Fold one event in, as the shipped reducer does. Events it does not project are ignored.
    pub fn apply(&mut self, event: &Value) {
        let Some(kind) = event.get("type").and_then(Value::as_str) else {
            return;
        };
        match kind {
            "usage_update" => {
                if let Some(usage) = event.get("usage") {
                    self.token_usage.add_step(usage);
                }
            }
            "om_status" => self.apply_status(event),
            "om_observation_start" => self.om.status = "observing",
            "om_observation_end" => {
                self.om.status = "idle";
                self.om.observation_tokens = number(event, "observationTokens");
                self.om.pending_tokens = 0.0;
                self.om.threshold_percent = 0.0;
            }
            "om_observation_failed" | "om_reflection_failed" | "om_reflection_end" => {
                self.om.status = "idle";
                if kind == "om_reflection_end" {
                    self.om.observation_tokens = number(event, "compressedTokens");
                    self.om.reflection_threshold_percent =
                        percent(self.om.observation_tokens, self.om.reflection_threshold);
                }
            }
            "om_reflection_start" => {
                let tokens_to_reflect = number(event, "tokensToReflect");
                self.om.status = "reflecting";
                self.om.observation_tokens = tokens_to_reflect;
                self.om.reflection_threshold_percent =
                    percent(tokens_to_reflect, self.om.reflection_threshold);
            }
            "state_changed" => self.apply_thresholds(event),
            "thread_changed" => self.reset_om(),
            "thread_created" => self.reset(),
            _ => {}
        }
    }

    /// Reset the observational-memory progress, as the shipped `resetThread` does. The token
    /// tally is not touched: a thread switch rehydrates it from the thread's persisted metadata.
    pub fn reset_om(&mut self) {
        self.om = OmProgress::default();
    }

    /// A brand-new thread starts with no usage and no OM progress.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The display state of a thread restored from its persisted metadata: the tally it saved
    /// (merged over the empty tally, as the shipped `{...createEmptyTokenUsage(), ...saved}` does)
    /// and no observational-memory progress.
    pub fn restored(saved_usage: Option<&Value>) -> Self {
        let mut state = Self::default();
        if let Some(saved) = saved_usage.and_then(Value::as_object) {
            state.token_usage.values.extend(saved.clone());
        }
        state
    }

    fn apply_status(&mut self, event: &Value) {
        let Some(windows) = event.get("windows") else {
            return;
        };
        let messages = windows.pointer("/active/messages");
        let observations = windows.pointer("/active/observations");
        let buffered_observations = windows.pointer("/buffered/observations");
        let buffered_reflection = windows.pointer("/buffered/reflection");
        let field = |value: Option<&Value>, key: &str| {
            value
                .and_then(|value| value.get(key))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };

        self.om.pending_tokens = field(messages, "tokens");
        self.om.threshold = field(messages, "threshold");
        self.om.threshold_percent = percent(self.om.pending_tokens, self.om.threshold);
        self.om.observation_tokens = field(observations, "tokens");
        self.om.reflection_threshold = field(observations, "threshold");
        self.om.reflection_threshold_percent =
            percent(self.om.observation_tokens, self.om.reflection_threshold);
        self.om.projected_message_removal = field(buffered_observations, "projectedMessageRemoval");
        self.om.reflection_input_tokens = field(buffered_reflection, "inputObservationTokens");
        self.om.reflection_output_tokens = field(buffered_reflection, "observationTokens");
    }

    fn apply_thresholds(&mut self, event: &Value) {
        let keys = event
            .get("changedKeys")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let mut observation = false;
        let mut reflection = false;
        for key in keys {
            observation |= key == "observationThreshold";
            reflection |= key == "reflectionThreshold";
        }
        let state = event.get("state");
        if observation
            && let Some(value) = state
                .and_then(|state| state.get("observationThreshold"))
                .and_then(Value::as_f64)
        {
            self.om.threshold = value;
            self.om.threshold_percent = percent(self.om.pending_tokens, value);
        }
        if reflection
            && let Some(value) = state
                .and_then(|state| state.get("reflectionThreshold"))
                .and_then(Value::as_f64)
        {
            self.om.reflection_threshold = value;
            self.om.reflection_threshold_percent = percent(self.om.observation_tokens, value);
        }
    }
}

fn number(event: &Value, key: &str) -> f64 {
    event.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// `value / threshold * 100`, zero when the threshold is not positive, as the shipped reducer.
fn percent(value: f64, threshold: f64) -> f64 {
    if threshold > 0.0 {
        value / threshold * 100.0
    } else {
        0.0
    }
}

/// JS prints an integral number without a fraction; serde prints it with `.0`.
fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        return json!(value as i64);
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_state_projects_the_shipped_defaults() {
        let state = DisplayState::default();
        assert_eq!(
            state.token_usage(),
            json!({"promptTokens":0,"completionTokens":0,"totalTokens":0,"cachedInputTokens":0,"cacheCreationInputTokens":0})
        );
        assert_eq!(
            state.om_progress(),
            json!({"status":"idle","pendingTokens":0,"threshold":30000,"thresholdPercent":0,"observationTokens":0,"reflectionThreshold":40000,"reflectionThresholdPercent":0,"projectedMessageRemoval":0,"projectedReflectionSavings":0})
        );
    }

    #[test]
    fn usage_updates_sum_each_step_and_keep_optional_counts_only_when_reported() {
        let mut state = DisplayState::default();
        state.apply(&json!({"type":"usage_update","usage":{"promptTokens":10,"completionTokens":4,"totalTokens":14,"cachedInputTokens":2,"cacheCreationInputTokens":0,"raw":{"a":1}}}));
        state.apply(&json!({"type":"usage_update","usage":{"promptTokens":5,"completionTokens":1,"totalTokens":6,"cachedInputTokens":0,"cacheCreationInputTokens":0,"reasoningTokens":3,"raw":{"a":2}}}));
        assert_eq!(
            state.token_usage(),
            json!({"promptTokens":15,"completionTokens":5,"totalTokens":20,"cachedInputTokens":2,"cacheCreationInputTokens":0,"reasoningTokens":3,"raw":{"a":2}})
        );
    }

    #[test]
    fn om_status_drives_thresholds_and_projected_savings() {
        let mut state = DisplayState::default();
        state.apply(&json!({"type":"om_status","generationCount":1,"stepNumber":2,"windows":{
            "active":{"messages":{"tokens":15000,"threshold":30000},"observations":{"tokens":1000,"threshold":40000}},
            "buffered":{"observations":{"chunks":1,"messageTokens":0,"projectedMessageRemoval":7,"observationTokens":0,"status":"idle"},
                        "reflection":{"inputObservationTokens":900,"observationTokens":300,"status":"idle"}}}}));
        assert_eq!(
            state.om_progress(),
            json!({"status":"idle","pendingTokens":15000,"threshold":30000,"thresholdPercent":50,"observationTokens":1000,"reflectionThreshold":40000,"reflectionThresholdPercent":2.5,"projectedMessageRemoval":7,"projectedReflectionSavings":600})
        );
    }

    #[test]
    fn a_new_thread_resets_usage_and_om_progress() {
        let mut state = DisplayState::default();
        state.apply(&json!({"type":"usage_update","usage":{"promptTokens":9,"completionTokens":1,"totalTokens":10}}));
        state.apply(&json!({"type":"om_observation_start"}));
        state.apply(&json!({"type":"thread_created"}));
        assert_eq!(state, DisplayState::default());
    }

    #[test]
    fn unknown_events_leave_the_state_untouched() {
        let mut state = DisplayState::default();
        let before = state.clone();
        state.apply(&json!({"type":"text_delta","text":"hi"}));
        state.apply(&json!({"noType":true}));
        assert_eq!(state, before);
    }

    #[test]
    fn a_restored_thread_continues_from_its_saved_tally() {
        let saved = json!({"promptTokens":40,"totalTokens":52,"raw":{"a":1}});
        let mut state = DisplayState::restored(Some(&saved));
        assert_eq!(
            state.token_usage(),
            json!({"promptTokens":40,"completionTokens":0,"totalTokens":52,"cachedInputTokens":0,"cacheCreationInputTokens":0,"raw":{"a":1}})
        );
        state.apply(&json!({"type":"usage_update","usage":{"promptTokens":1,"completionTokens":1,"totalTokens":2}}));
        assert_eq!(state.token_usage()["promptTokens"], json!(41));
    }

    #[test]
    fn a_thread_without_saved_usage_restores_the_empty_state() {
        assert_eq!(DisplayState::restored(None), DisplayState::default());
        assert_eq!(
            DisplayState::restored(Some(&json!(null))),
            DisplayState::default()
        );
    }
}
