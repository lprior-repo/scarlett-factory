//! Borrowing lookup equivalent to @mastra/core's getModelReasoningOptions.
//! The compact registry artifact is extracted from the pinned package, not hand-curated.

use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ReasoningOption {
    Effort {
        values: Vec<String>,
    },
    BudgetTokens {
        #[serde(skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
    Toggle,
}

#[derive(Debug, Deserialize)]
struct ProviderReasoningData {
    models: HashSet<String>,
    reasoning: HashMap<String, Vec<ReasoningOption>>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ReasoningRegistry {
    #[cfg(test)]
    version: String,
    providers: HashMap<String, ProviderReasoningData>,
}

impl ReasoningRegistry {
    /// Loads capability data from the pinned, offline Mastra package.
    pub(super) fn pinned() -> Result<Self, serde_json::Error> {
        serde_json::from_str(include_str!("factory-model-reasoning-registry.json"))
    }

    /// Returns provider-published reasoning controls by borrow. `None` means no source
    /// describes the model; `Some(&[])` means an answering source supplies no controls.
    pub(super) fn get_model_reasoning_options(
        &self,
        model_router_id: &str,
    ) -> Option<&[ReasoningOption]> {
        let (router_provider, model_id) = parse_model_string(model_router_id)?;
        let provider = if router_provider == "amazon-bedrock" {
            "aws-bedrock"
        } else {
            router_provider
        };
        if provider == "aws-bedrock" {
            return self.bedrock_options(model_id);
        }
        if let Some(options) = self.source_options(provider, model_id) {
            return Some(options);
        }
        let (nested_provider, nested_model) = split_nested_model(model_id)?;
        let gateway_provider = format!("{provider}/{nested_provider}");
        self.source_options(&gateway_provider, nested_model)
            .or_else(|| self.source_options(nested_provider, nested_model))
    }

    fn source_options(&self, provider: &str, model_id: &str) -> Option<&[ReasoningOption]> {
        let data = self.providers.get(provider)?;
        if let Some(options) = data.reasoning.get(model_id) {
            return Some(options);
        }
        data.models.contains(model_id).then_some(&[])
    }

    fn bedrock_options(&self, model_id: &str) -> Option<&[ReasoningOption]> {
        if let Some(options) = self.source_options("aws-bedrock", model_id) {
            return Some(options);
        }
        let (vendor, short_id) = bedrock_vendor_model(strip_bedrock_region(model_id));
        if let Some(options) = self.source_options("aws-bedrock", short_id) {
            return Some(options);
        }
        vendor.and_then(|provider| self.source_options(provider, short_id))
    }
}

/// Matches Mastra's first-slash split; unqualified and malformed strings have no provider.
fn parse_model_string(model: &str) -> Option<(&str, &str)> {
    let (provider, model_id) = model.split_once('/')?;
    (!provider.is_empty() && !model_id.is_empty()).then_some((provider, model_id))
}

fn strip_bedrock_region(model_id: &str) -> &str {
    [
        "global.", "us-gov.", "us.", "eu.", "apac.", "jp.", "au.", "in.",
    ]
    .into_iter()
    .find_map(|prefix| model_id.strip_prefix(prefix))
    .unwrap_or(model_id)
}

fn bedrock_vendor_model(model_id: &str) -> (Option<&str>, &str) {
    let known_vendors = [
        "anthropic",
        "xai",
        "meta",
        "amazon",
        "cohere",
        "mistral",
        "ai21",
        "deepseek",
        "openai",
    ];
    if let Some((vendor, short)) = model_id.split_once('.')
        && known_vendors.contains(&vendor)
        && !short.is_empty()
        && !model_id.starts_with("openai.gpt-oss-")
    {
        return (Some(vendor), short);
    }
    let vendor = [
        ("claude", "anthropic"),
        ("grok", "xai"),
        ("llama", "meta"),
        ("nova", "amazon"),
        ("titan", "amazon"),
        ("command", "cohere"),
        ("mistral", "mistral"),
        ("mixtral", "mistral"),
        ("pixtral", "mistral"),
        ("jamba", "ai21"),
        ("deepseek", "deepseek"),
    ]
    .into_iter()
    .find_map(|(prefix, vendor)| model_id.starts_with(prefix).then_some(vendor));
    (vendor, model_id)
}

fn split_nested_model(model_id: &str) -> Option<(&str, &str)> {
    let (provider, nested) = model_id.split_once('/')?;
    (!provider.is_empty() && !nested.is_empty()).then_some((provider, nested))
}

#[cfg(test)]
mod tests {
    use super::ReasoningRegistry;
    use serde_json::Value;

    #[test]
    fn matches_pinned_shipped_reasoning_oracle() {
        let registry = ReasoningRegistry::pinned().expect("extracted registry is valid JSON");
        let oracle: Value =
            serde_json::from_str(include_str!("factory-model-reasoning-oracle.json"))
                .expect("sealed oracle is valid JSON");
        assert_eq!(oracle["version"], registry.version);
        let cases = oracle["cases"]
            .as_array()
            .expect("oracle cases are an array");
        cases.iter().for_each(|case| {
            let model = case["model"].as_str().expect("case model is a string");
            let actual = serde_json::to_value(registry.get_model_reasoning_options(model))
                .expect("reasoning options serialize");
            assert_eq!(actual, case["options"], "oracle case {}", case["id"]);
        });
    }

    #[test]
    #[ignore = "requires SCARLETT_REASONING_RECEIPTS set to the all-cases output, factory-model-reasoning-oracle.json"]
    fn matches_every_installed_reasoning_lookup() {
        let source =
            std::env::var_os("SCARLETT_REASONING_RECEIPTS").expect("all-cases output path");
        let observed = std::fs::read(source).expect("original model reasoning observations");
        let cases: Vec<(String, Value)> =
            serde_json::from_slice(&observed).expect("original model reasoning receipt array");
        assert!(!cases.is_empty());
        let registry = ReasoningRegistry::pinned().expect("extracted registry is valid JSON");
        for (model, expected) in &cases {
            let actual = serde_json::to_value(registry.get_model_reasoning_options(model))
                .expect("reasoning options serialize");
            assert_eq!(&actual, expected, "{model}");
        }
        println!("Matched {} exact reasoning lookups", cases.len());
    }
}
