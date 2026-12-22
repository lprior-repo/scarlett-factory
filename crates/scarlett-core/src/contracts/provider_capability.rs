use crate::contracts::provider_model_id::{parse_model_string, resolve_bedrock_vendor_model};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Capability {
    Attachment,
    Temperature,
    StructuredOutput,
}

pub trait ProviderCapabilityRegistry {
    fn capability_models(&self, provider: &str, capability: Capability) -> Option<&[&str]>;

    fn provider_models(&self, provider: &str) -> Option<&[&str]>;
}

pub fn model_supports_capability<R: ProviderCapabilityRegistry + ?Sized>(
    registry: &R,
    model_router_id: &str,
    capability: Capability,
) -> Option<bool> {
    let (parsed_provider, parsed_model_id) = parse_model_string(model_router_id);
    let provider = parsed_provider.map_or("", provider_alias);
    let (bedrock_vendor, model_id) = if provider == "aws-bedrock" {
        resolve_bedrock_vendor_model(parsed_model_id)
    } else {
        (None, parsed_model_id)
    };

    if let Some(override_value) = capability_override(capability, provider, model_id)
        .or_else(|| capability_override(capability, "", model_router_id))
    {
        return Some(override_value);
    }
    if provider.is_empty() {
        return None;
    }
    let direct_support = listed_support(registry, provider, model_id, capability);
    if direct_support == Some(true) {
        return Some(true);
    }

    let gateway_answered = direct_support.is_some()
        && registry
            .provider_models(provider)
            .is_some_and(|models| models.contains(&model_id));
    if !gateway_answered
        && let Some((nested_provider, nested_model_id)) = model_id.split_once('/')
        && !nested_provider.is_empty()
        && !nested_model_id.is_empty()
        && let Some(nested_support) =
            listed_support(registry, nested_provider, nested_model_id, capability)
    {
        return Some(nested_support);
    }

    if provider == "aws-bedrock"
        && direct_support.is_none()
        && let Some(vendor) = bedrock_vendor
        && let Some(vendor_support) = listed_support(registry, vendor, model_id, capability)
    {
        return Some(vendor_support);
    }
    direct_support
}

fn listed_support<R: ProviderCapabilityRegistry + ?Sized>(
    registry: &R,
    provider: &str,
    model_id: &str,
    capability: Capability,
) -> Option<bool> {
    registry
        .capability_models(provider, capability)
        .map(|models| models.contains(&model_id))
}

fn provider_alias(provider: &str) -> &str {
    match provider {
        "amazon-bedrock" => "aws-bedrock",
        other => other,
    }
}

fn capability_override(capability: Capability, provider: &str, model_id: &str) -> Option<bool> {
    match (capability, provider, model_id) {
        (Capability::StructuredOutput, "deepseek", "deepseek-v4-pro")
        | (Capability::StructuredOutput, "", "deepseek/deepseek-v4-pro") => Some(false),
        (Capability::Temperature, "aws-bedrock", "grok-4.6")
        | (Capability::Temperature, "", "aws-bedrock/grok-4.6") => Some(false),
        _ => None,
    }
}
