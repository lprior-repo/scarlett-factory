use std::collections::BTreeMap;

use scarlett_core::contracts::provider_capability::{
    Capability, ProviderCapabilityRegistry, model_supports_capability,
};
use serde_json::Value;

type ModelLists<'a> = BTreeMap<&'a str, Vec<&'a str>>;

struct Registry<'a> {
    capabilities: BTreeMap<&'a str, ModelLists<'a>>,
    models: ModelLists<'a>,
}

impl ProviderCapabilityRegistry for Registry<'_> {
    fn capability_models(&self, provider: &str, capability: Capability) -> Option<&[&str]> {
        let key = match capability {
            Capability::Attachment => "attachment",
            Capability::Temperature => "temperature",
            Capability::StructuredOutput => "structuredOutput",
        };
        self.capabilities.get(provider)?.get(key).map(Vec::as_slice)
    }

    fn provider_models(&self, provider: &str) -> Option<&[&str]> {
        self.models.get(provider).map(Vec::as_slice)
    }
}

fn model_lists(source: &Value) -> Option<ModelLists<'_>> {
    source
        .as_object()?
        .iter()
        .map(|(key, models)| {
            Some((
                key.as_str(),
                models
                    .as_array()?
                    .iter()
                    .map(Value::as_str)
                    .collect::<Option<Vec<_>>>()?,
            ))
        })
        .collect()
}

fn registry(case: &Value) -> Option<Registry<'_>> {
    Some(Registry {
        capabilities: case["capabilityModels"]
            .as_object()?
            .iter()
            .map(|(key, source)| Some((key.as_str(), model_lists(source)?)))
            .collect::<Option<_>>()?,
        models: model_lists(&case["providerModels"])?,
    })
}

#[test]
fn matches_pinned_capability_decisions() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("../../../../rust/parity/provider-capability-inputs.jsonl").lines() {
        let case: Value = serde_json::from_str(line)?;
        let registry = registry(&case).ok_or("invalid registry fixture")?;
        let model = case["model"].as_str().ok_or("model must be a string")?;
        let capability = match case["capability"].as_str() {
            Some("attachment") => Capability::Attachment,
            Some("temperature") => Capability::Temperature,
            Some("structuredOutput") => Capability::StructuredOutput,
            _ => return Err("unknown capability fixture".into()),
        };
        assert_eq!(
            Value::from(model_supports_capability(&registry, model, capability)),
            *case.get("answer").ok_or("missing pinned answer")?,
            "{}",
            case["name"]
        );
    }
    Ok(())
}
