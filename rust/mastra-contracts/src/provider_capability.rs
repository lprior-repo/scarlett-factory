//! Pure capability lookup rules over caller-supplied provider capability data.
//!
//! This implements the decision in `@mastra/core/dist/provider-registry-B9YvVrng.js`.
//! The registry seam borrows its data and does not handle capability file discovery.

use crate::provider_model_id::{parse_model_string, resolve_bedrock_vendor_model};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Capability {
    /// Models that support attachments.
    Attachment,
    /// Models that support temperature configuration.
    Temperature,
    /// Models that support structured output.
    StructuredOutput,
}

/// Immutable lookup seam for externally supplied capability and provider catalogs.
pub trait ProviderCapabilityRegistry {
    /// Returns the models explicitly listed for this provider and dimension.
    /// `None` means the dimension is unknown or unavailable; `Some([])` is known-empty.
    fn capability_models(&self, provider: &str, capability: Capability) -> Option<&[&str]>;

    /// Returns the provider's model catalog, if available.
    fn provider_models(&self, provider: &str) -> Option<&[&str]>;
}

/// Answers whether a model supports a capability using supplied registry data.
///
/// Direct provider support is authoritative when true. Known false is preserved,
/// except nested-model lookup may replace it when the outer provider does not list
/// the model. Nested IDs are resolved once. Bedrock vendor fallback applies only
/// when the Bedrock dimension is unavailable.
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
