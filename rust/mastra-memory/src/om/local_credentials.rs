use serde_json::{Map, Value};

use super::config_routes::js_trim;

pub trait LocalCredentials {
    fn oauth(&self, credential_id: &str) -> bool;
    fn stored_api_key(&self, provider: &str) -> bool;
    fn direct_api_key(&self, provider: &str) -> bool;
}

pub struct AuthEntries<'a> {
    entries: &'a Map<String, Value>,
}

impl<'a> AuthEntries<'a> {
    pub fn new(entries: &'a Map<String, Value>) -> Self {
        Self { entries }
    }

    fn api_key(&self, storage_key: &str) -> Option<&'a str> {
        let credential = self.entries.get(storage_key)?;
        if credential["type"].as_str() != Some("api_key") {
            return None;
        }
        credential["key"].as_str()
    }
}

impl LocalCredentials for AuthEntries<'_> {
    fn oauth(&self, credential_id: &str) -> bool {
        self.entries
            .get(credential_id)
            .and_then(|credential| credential["type"].as_str())
            == Some("oauth")
    }

    fn stored_api_key(&self, provider: &str) -> bool {
        self.api_key(&format!("apikey:{provider}"))
            .is_some_and(|key| !key.is_empty())
    }

    fn direct_api_key(&self, provider: &str) -> bool {
        self.api_key(provider)
            .is_some_and(|key| !js_trim(key).is_empty())
    }
}
