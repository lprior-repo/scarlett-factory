use std::fmt;

use serde_json::Value;

use crate::settings::defaults;
use crate::settings::js::Obj;

const SIGNAL_KEYS: [&str; 6] = [
    "unixSocketPubSub",
    "experimentalGithubSignals",
    "experimentalCrossAgentSignals",
    "experimentalScheduleTools",
    "experimentalKnowledge",
    "githubPollIntervalMs",
];

#[derive(Debug)]
pub enum SettingsError {
    Io(std::io::Error),
    Json(serde_json::Error),
    AuthNotObject,
    TypeError(&'static str),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Json(e) => write!(f, "json: {e}"),
            Self::AuthNotObject => f.write_str("auth.json root is null"),
            Self::TypeError(what) => write!(f, "TypeError: {what}"),
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<std::io::Error> for SettingsError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for SettingsError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub doc: Obj,
    pub experimental_agent_settings_path: Option<String>,
    pub loaded_signals: Option<Obj>,
}

impl Settings {
    pub fn defaults() -> Self {
        Self {
            doc: defaults::defaults(),
            experimental_agent_settings_path: None,
            loaded_signals: None,
        }
    }

    pub fn remember_loaded(&mut self) {
        self.loaded_signals = self.doc.get("signals").and_then(Value::as_object).cloned();
    }
}

pub fn signal_settings_equal(left: &Obj, right: &Obj) -> bool {
    SIGNAL_KEYS.iter().all(|k| left.get(*k) == right.get(*k))
}
