//! Local credential lookups behind the provider-access check of `resolveOMResponseContext`
//! in `@mastra/factory` `routes/config.js`: the `auth.json` entries that `authStorage`
//! reads (`get`, `hasStoredApiKey`), keyed the way the dist keys them.

use serde_json::{Map, Value};

use super::config_routes::js_trim;

/// The credentials the local auth storage holds, by storage key.
pub trait LocalCredentials {
    /// `authStorage.get(credentialId)?.type === "oauth"`.
    fn oauth(&self, credential_id: &str) -> bool;
    /// `authStorage.hasStoredApiKey(provider)`: an `apikey:<provider>` row with a non-empty key.
    fn stored_api_key(&self, provider: &str) -> bool;
    /// `authStorage.get(provider)` as an api key whose trimmed value is non-empty.
    fn direct_api_key(&self, provider: &str) -> bool;
}

/// The `auth.json` entries as a JSON object of storage key to credential.
pub struct AuthEntries<'a> {
    entries: &'a Map<String, Value>,
}

impl<'a> AuthEntries<'a> {
    pub fn new(entries: &'a Map<String, Value>) -> Self {
        Self { entries }
    }

    /// The key of an api-key credential stored under `storage_key`.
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
