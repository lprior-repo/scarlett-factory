//! In-memory settings document, mirroring the JS `Settings` object plus the
//! `loadedSignalSettings` WeakMap as an owned field.

use std::fmt;

use serde_json::Value;

use crate::defaults;
use crate::js::Obj;

/// Keys compared by `signalSettingsEqual` in `settings.js`.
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
    /// `migrateFromAuth` received an `auth.json` whose root is `null`.
    AuthNotObject,
    /// A JS property access would throw a TypeError on this shape.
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

/// A loaded settings document.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The JSON object written to `settings.json`.
    pub doc: Obj,
    /// Raw `experimentalAgent` value that failed validation, with the path it was read from.
    /// JS keeps this as `_experimentalAgentSettingsPath` on the object and strips it on save.
    pub experimental_agent_settings_path: Option<String>,
    /// Snapshot of `signals` taken at load/save time (`loadedSignalSettings`).
    pub loaded_signals: Option<Obj>,
}

impl Settings {
    /// `DEFAULTS` as a settings document, with no loaded-signal snapshot.
    pub fn defaults() -> Self {
        Self {
            doc: defaults::defaults(),
            experimental_agent_settings_path: None,
            loaded_signals: None,
        }
    }

    /// `rememberLoadedSettings`: snapshot the current signals.
    pub fn remember_loaded(&mut self) {
        self.loaded_signals = self.doc.get("signals").and_then(Value::as_object).cloned();
    }
}

/// `signalSettingsEqual`: compares the six signal keys with JS `===` semantics.
pub fn signal_settings_equal(left: &Obj, right: &Obj) -> bool {
    SIGNAL_KEYS.iter().all(|k| left.get(*k) == right.get(*k))
}
