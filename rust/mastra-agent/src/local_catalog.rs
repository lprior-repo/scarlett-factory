//! Production `CatalogPorts` for the server-global (local) catalog. Reasoning controls come from
//! the installed package's dist files via `ReasoningCatalog`. Credentials, the gateway key, the
//! controller's model listing, the gateway listing and custom provider records live in stores
//! the caller owns, so they are supplied in a `CatalogSnapshot` at construction.

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::model_catalog::{
    CatalogError, CatalogPorts, CustomProviderRecord, GatewayModel, ModelEntry, StoredCredential,
};
use crate::model_reasoning::ReasoningCatalog;

/// Values read from the caller's stores. Failed reads stay `Err` so the catalog reports them
/// exactly where the port's contract says it does.
#[derive(Debug, Clone)]
pub struct CatalogSnapshot {
    pub available_models: Result<Vec<ModelEntry>, CatalogError>,
    pub gateway_models: Result<Vec<GatewayModel>, CatalogError>,
    /// Keyed by the stored (auth) provider id.
    pub stored_credentials: HashMap<String, StoredCredential>,
    pub gateway_api_key: Option<String>,
    pub custom_providers: Result<Vec<CustomProviderRecord>, CatalogError>,
}

#[derive(Debug)]
pub struct LocalCatalog {
    reasoning: ReasoningCatalog,
    snapshot: CatalogSnapshot,
}

impl LocalCatalog {
    /// Reads the package registry under `dist_dir` and pairs it with the caller's snapshot.
    pub fn new(dist_dir: &Path, snapshot: CatalogSnapshot) -> Result<Self, CatalogError> {
        Ok(Self {
            reasoning: ReasoningCatalog::load(dist_dir)?,
            snapshot,
        })
    }
}

impl CatalogPorts for LocalCatalog {
    fn available_models(&self) -> Result<Vec<ModelEntry>, CatalogError> {
        self.snapshot.available_models.clone()
    }

    fn gateway_models(&self) -> Result<Vec<GatewayModel>, CatalogError> {
        self.snapshot.gateway_models.clone()
    }

    fn stored_credential(&self, provider_id: &str) -> Option<StoredCredential> {
        self.snapshot.stored_credentials.get(provider_id).cloned()
    }

    fn has_stored_api_key(&self, provider: &str) -> bool {
        matches!(
            self.snapshot.stored_credentials.get(provider),
            Some(StoredCredential::ApiKey { .. })
        )
    }

    fn gateway_api_key(&self) -> Option<String> {
        self.snapshot.gateway_api_key.clone()
    }

    fn reasoning_options(&self, model_id: &str) -> Option<Value> {
        self.reasoning.reasoning_options(model_id)
    }

    fn custom_providers(&self) -> Result<Vec<CustomProviderRecord>, CatalogError> {
        self.snapshot.custom_providers.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::error::Error;
    use std::path::PathBuf;

    use serde_json::json;

    use super::{CatalogSnapshot, LocalCatalog};
    use crate::model_catalog::{CatalogError, CatalogPorts, StoredCredential};

    type TestResult = Result<(), Box<dyn Error>>;

    struct Dist(PathBuf);

    impl Dist {
        fn new(name: &str) -> Result<Self, Box<dyn Error>> {
            let root =
                std::env::temp_dir().join(format!("local-catalog-{name}-{}", std::process::id()));
            std::fs::create_dir_all(root.join("capabilities"))?;
            std::fs::write(
                root.join("provider-registry.json"),
                r#"{"providers": {"openai": {"gateway": "models.dev", "models": ["gpt-5"]}}}"#,
            )?;
            std::fs::write(
                root.join("capabilities").join("openai.json"),
                r#"{"reasoning": {"gpt-5": [{"type": "toggle"}]}}"#,
            )?;
            Ok(Self(root))
        }
    }

    impl Drop for Dist {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot() -> CatalogSnapshot {
        CatalogSnapshot {
            available_models: Ok(Vec::new()),
            gateway_models: Ok(Vec::new()),
            stored_credentials: HashMap::from([
                (
                    "openai".to_owned(),
                    StoredCredential::ApiKey {
                        key: "sk-test".to_owned(),
                    },
                ),
                ("anthropic".to_owned(), StoredCredential::OAuth),
            ]),
            gateway_api_key: None,
            custom_providers: Err(CatalogError("store offline".to_owned())),
        }
    }

    #[test]
    fn only_api_key_credentials_count_as_stored_api_keys() -> TestResult {
        let dist = Dist::new("api-key")?;
        let catalog = LocalCatalog::new(&dist.0, snapshot()).map_err(|error| error.0)?;
        assert!(catalog.has_stored_api_key("openai"));
        assert!(!catalog.has_stored_api_key("anthropic"));
        assert!(!catalog.has_stored_api_key("unknown"));
        Ok(())
    }

    #[test]
    fn stored_credential_returns_the_recorded_value() -> TestResult {
        let dist = Dist::new("credential")?;
        let catalog = LocalCatalog::new(&dist.0, snapshot()).map_err(|error| error.0)?;
        assert_eq!(
            catalog.stored_credential("anthropic"),
            Some(StoredCredential::OAuth)
        );
        assert_eq!(catalog.stored_credential("missing"), None);
        Ok(())
    }

    #[test]
    fn reasoning_comes_from_the_dist_files() -> TestResult {
        let dist = Dist::new("reasoning")?;
        let catalog = LocalCatalog::new(&dist.0, snapshot()).map_err(|error| error.0)?;
        assert_eq!(
            catalog.reasoning_options("openai/gpt-5"),
            Some(json!([{"type": "toggle"}]))
        );
        Ok(())
    }

    #[test]
    fn failed_custom_provider_read_is_reported_not_hidden() -> TestResult {
        let dist = Dist::new("custom")?;
        let catalog = LocalCatalog::new(&dist.0, snapshot()).map_err(|error| error.0)?;
        assert_eq!(
            catalog.custom_providers(),
            Err(CatalogError("store offline".to_owned()))
        );
        Ok(())
    }
}
