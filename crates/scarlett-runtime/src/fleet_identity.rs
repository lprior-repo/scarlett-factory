use serde_json::Value;
use thiserror::Error;

use scarlett_core::fleet::ModelTier;

const PROVIDER_KEY: &str = "provider";
const MODEL_KEY: &str = "model";
const EFFORT_KEY: &str = "effort";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderIdentity {
    provider: String,
    model: String,
    effort: Option<String>,
    model_tier: ModelTier,
}

impl ProviderIdentity {
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        effort: Option<String>,
    ) -> Result<Self, FleetIdentityError> {
        let provider = provider.into();
        let model = model.into();
        let model_tier = match (provider.as_str(), model.as_str(), effort.as_deref()) {
            ("ai-deals", "auto", None) => ModelTier::Auto,
            ("openai-codex", "gpt-6.2-sol", Some("low")) => ModelTier::SolLow,
            ("local-3090-llama", "muse-glimmer-1.5-30b", None)
            | ("glimmer-5090", "glimmer-15-30b", None) => ModelTier::LocalGpu,
            ("topapi", "gpt-5.6-luna", None) => ModelTier::Mid,
            ("topapi", "gpt-6.2-sol" | "gpt-6.3-astra", None) => ModelTier::Smart,
            _ => {
                return Err(FleetIdentityError::UnsupportedIdentity {
                    provider,
                    model,
                    effort,
                });
            }
        };
        Ok(Self {
            provider,
            model,
            effort,
            model_tier,
        })
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }

    pub fn model_tier(&self) -> ModelTier {
        self.model_tier
    }

    pub const fn station_tier(&self) -> Option<scarlett_types::Tier> {
        use scarlett_types::Tier;
        match self.model_tier {
            ModelTier::LocalGpu => Some(Tier::Cheap),
            ModelTier::Mid => Some(Tier::Mid),
            ModelTier::Smart => Some(Tier::Smart),
            ModelTier::Auto | ModelTier::SolLow => None,
        }
    }

    pub fn parse_route(value: &Value) -> Result<Self, FleetIdentityError> {
        let object = value
            .as_object()
            .ok_or(FleetIdentityError::InvalidIdentityShape)?;
        if object
            .keys()
            .any(|key| ![PROVIDER_KEY, MODEL_KEY, EFFORT_KEY].contains(&key.as_str()))
        {
            return Err(FleetIdentityError::UnknownField);
        }
        let provider = required_string(object.get(PROVIDER_KEY), PROVIDER_KEY)?;
        let model = required_string(object.get(MODEL_KEY), MODEL_KEY)?;
        let effort = match object.get(EFFORT_KEY) {
            None => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => return Err(FleetIdentityError::InvalidField(EFFORT_KEY)),
        };
        Self::new(provider, model, effort)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetJobConfig<'a> {
    identity: &'a ProviderIdentity,
}

impl<'a> FleetJobConfig<'a> {
    pub fn from_identity(identity: &'a ProviderIdentity) -> Self {
        Self { identity }
    }

    pub fn identity(&self) -> &ProviderIdentity {
        self.identity
    }

    pub fn verify_runtime_identity(
        &self,
        provider: &str,
        model: &str,
        effort: Option<&str>,
    ) -> Result<(), FleetIdentityError> {
        let actual = ProviderIdentity::new(provider, model, effort.map(str::to_owned))?;
        self.verify_identity(actual)
    }

    pub fn verify_receipt(&self, receipt: &Value) -> Result<(), FleetIdentityError> {
        let receipt_identity = FleetReceiptIdentity::parse(receipt)?;
        self.verify_identity(receipt_identity.identity)
    }

    pub fn expected_receipt_identity(&self) -> Value {
        self.identity.to_value()
    }

    fn verify_identity(&self, actual: ProviderIdentity) -> Result<(), FleetIdentityError> {
        if actual != *self.identity {
            return Err(FleetIdentityError::IdentityMismatch {
                expected: Box::new(self.identity.clone()),
                actual: Box::new(actual),
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetReceiptIdentity {
    identity: ProviderIdentity,
}

impl FleetReceiptIdentity {
    pub fn parse(receipt: &Value) -> Result<Self, FleetIdentityError> {
        Ok(Self {
            identity: ProviderIdentity::parse_route(receipt)?,
        })
    }

    pub fn identity(&self) -> &ProviderIdentity {
        &self.identity
    }
}

impl ProviderIdentity {
    fn to_value(&self) -> Value {
        let mut value = serde_json::Map::new();
        value.insert(
            PROVIDER_KEY.to_owned(),
            Value::String(self.provider.clone()),
        );
        value.insert(MODEL_KEY.to_owned(), Value::String(self.model.clone()));
        if let Some(effort) = &self.effort {
            value.insert(EFFORT_KEY.to_owned(), Value::String(effort.clone()));
        }
        Value::Object(value)
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum FleetIdentityError {
    #[error("fleet identity must be an object")]
    InvalidIdentityShape,
    #[error("fleet identity field {0} must be a string")]
    InvalidField(&'static str),
    #[error("fleet identity contains an unknown field")]
    UnknownField,
    #[error("fleet identity is missing required field {0}")]
    MissingField(&'static str),
    #[error("unsupported fleet identity provider={provider}, model={model}, effort={effort:?}")]
    UnsupportedIdentity {
        provider: String,
        model: String,
        effort: Option<String>,
    },
    #[error("runtime or receipt identity differs from the trusted job configuration")]
    IdentityMismatch {
        expected: Box<ProviderIdentity>,
        actual: Box<ProviderIdentity>,
    },
}

fn required_string(value: Option<&Value>, key: &'static str) -> Result<String, FleetIdentityError> {
    match value {
        None => Err(FleetIdentityError::MissingField(key)),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(_) => Err(FleetIdentityError::InvalidField(key)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        FleetIdentityError, FleetJobConfig, FleetReceiptIdentity, ModelTier, ProviderIdentity,
    };

    fn supported_identity(provider: &str, model: &str, effort: Option<&str>) -> ProviderIdentity {
        match ProviderIdentity::new(provider, model, effort.map(str::to_owned)) {
            Ok(identity) => identity,
            Err(error) => panic!("supported test route rejected: {error}"),
        }
    }

    #[test]
    fn configured_identities_map_only_the_two_validation_routes() {
        let auto_identity = supported_identity("ai-deals", "auto", None);
        let auto = FleetJobConfig::from_identity(&auto_identity);
        assert_eq!(auto.identity().model_tier(), ModelTier::Auto);

        let sol_identity = supported_identity("openai-codex", "gpt-6.2-sol", Some("low"));
        let sol = FleetJobConfig::from_identity(&sol_identity);
        assert_eq!(sol.identity().model_tier(), ModelTier::SolLow);
    }

    #[test]
    fn a_receipt_cannot_substitute_a_different_tier_or_provider() {
        let identity = supported_identity("topapi", "gpt-6.2-sol", None);
        let job = FleetJobConfig::from_identity(&identity);
        assert!(job.verify_receipt(&json!({"provider":"topapi","model":"gpt-6.2-sol"})).is_ok());
        for receipt in [
            json!({"provider":"openai-codex","model":"gpt-6.2-sol","effort":"low"}),
            json!({"provider":"topapi","model":"gpt-5.6-luna"}),
            json!({"provider":"untrusted","model":"gpt-6.2-sol"}),
        ] {
            assert!(job.verify_receipt(&receipt).is_err());
        }
    }

    #[test]
    fn unsupported_configured_identity_is_rejected() {
        assert!(matches!(
            ProviderIdentity::new("ai-deals", "other", None),
            Err(FleetIdentityError::UnsupportedIdentity { .. })
        ));
        assert!(matches!(
            ProviderIdentity::new("openai-codex", "gpt-6.2-sol", None),
            Err(FleetIdentityError::UnsupportedIdentity { .. })
        ));
        assert!(matches!(
            ProviderIdentity::new("AI-DEALS", "auto", None),
            Err(FleetIdentityError::UnsupportedIdentity { .. })
        ));
    }

    #[test]
    fn route_parser_rejects_case_variants_and_provider_aliases_without_fallback() {
        for route in [
            json!({ "provider": "AI-DEALS", "model": "auto" }),
            json!({ "provider": "surplus", "model": "auto" }),
            json!({ "provider": "ai-deals", "model": "AUTO" }),
            json!({ "provider": "openai-codex", "model": "gpt-6.2-sol", "effort": "LOW" }),
        ] {
            assert!(matches!(
                ProviderIdentity::parse_route(&route),
                Err(FleetIdentityError::UnsupportedIdentity { .. })
            ));
        }
        assert_eq!(
            ProviderIdentity::parse_route(&json!({
                "provider": "ai-deals",
                "model": "auto"
            }))
            .map(|identity| identity.model_tier()),
            Ok(ModelTier::Auto)
        );
        assert_eq!(
            ProviderIdentity::parse_route(&json!({
                "provider": "ai-deals",
                "model": "auto",
                "fallback": true
            })),
            Err(FleetIdentityError::UnknownField)
        );
    }

    #[test]
    fn trusted_runtime_route_must_match_expected_identity() {
        let identity = supported_identity("openai-codex", "gpt-6.2-sol", Some("low"));
        let config = FleetJobConfig::from_identity(&identity);
        assert_eq!(
            config.verify_runtime_identity("openai-codex", "gpt-6.2-sol", Some("low")),
            Ok(())
        );
        assert!(matches!(
            config.verify_runtime_identity("ai-deals", "auto", None),
            Err(FleetIdentityError::IdentityMismatch { .. })
        ));
        assert!(matches!(
            config.verify_runtime_identity("openai-codex", "gpt-6.2-sol", None),
            Err(FleetIdentityError::UnsupportedIdentity { .. })
        ));
    }

    #[test]
    fn auto_receipt_uses_logical_route_without_effort() {
        let identity = supported_identity("ai-deals", "auto", None);
        let config = FleetJobConfig::from_identity(&identity);
        let exact = json!({ "provider": "ai-deals", "model": "auto" });
        assert_eq!(config.expected_receipt_identity(), exact);
        assert_eq!(config.verify_receipt(&exact), Ok(()));
        assert!(matches!(
            config.verify_receipt(&json!({
                "provider": "ai-deals",
                "model": "auto",
                "effort": "low"
            })),
            Err(FleetIdentityError::UnsupportedIdentity { .. })
        ));
    }
    #[test]
    fn receipt_identity_requires_exact_provider_model_and_effort() {
        let identity = supported_identity("openai-codex", "gpt-6.2-sol", Some("low"));
        let config = FleetJobConfig::from_identity(&identity);
        let exact = json!({
            "provider": "openai-codex",
            "model": "gpt-6.2-sol",
            "effort": "low"
        });
        assert_eq!(config.verify_receipt(&exact), Ok(()));
        assert_eq!(config.expected_receipt_identity(), exact);
        assert_eq!(
            FleetReceiptIdentity::parse(&json!({
                "provider": "openai-codex",
                "model": "gpt-6.2-sol"
            })),
            Err(FleetIdentityError::UnsupportedIdentity {
                provider: "openai-codex".to_owned(),
                model: "gpt-6.2-sol".to_owned(),
                effort: None,
            })
        );
        assert!(matches!(
            config.verify_receipt(&json!({
                "provider": "ai-deals",
                "model": "auto"
            })),
            Err(FleetIdentityError::IdentityMismatch { .. })
        ));
        assert!(matches!(
            config.verify_receipt(&json!({
                "provider": "openai-codex",
                "model": "gpt-6.2-sol",
                "effort": "medium"
            })),
            Err(FleetIdentityError::UnsupportedIdentity { .. })
        ));
    }
}
