use rig_core::catalog::ModelFacts;
use rig_core::completion::{
    CachePoint, CacheRetention, CompletionRequest, Effort, GenerationOptions, OnUnsupported,
    Reasoning,
};
use rig_core::message::Message;
use rig_core::providers::anthropic::{completion::CacheTtl, wire::Messages as AnthropicMessagesWire};
use rig_core::providers::openai::extension::{REASONING_SUMMARY, ReasoningSummary};
use sha2::{Digest, Sha256};

const PROMPT_CACHE_KEY_PREFIX: &str = "scarlett:";
pub(super) const PROMPT_CACHE_KEY_HASH_PREFIX: &str = "scarlett:sha256:";
pub(super) const PROMPT_CACHE_KEY_MAX_LEN: usize = 64;

pub(super) fn prompt_cache_key(session_id: &str) -> String {
    let trimmed = session_id.trim();
    let max_raw_len = PROMPT_CACHE_KEY_MAX_LEN - PROMPT_CACHE_KEY_PREFIX.len();
    if !trimmed.is_empty()
        && trimmed.len() <= max_raw_len
        && !trimmed.starts_with("sha256:")
        && trimmed.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return format!("{PROMPT_CACHE_KEY_PREFIX}{trimmed}");
    }
    let digest = Sha256::digest(trimmed.as_bytes());
    let mut key = String::with_capacity(PROMPT_CACHE_KEY_MAX_LEN);
    key.push_str(PROMPT_CACHE_KEY_HASH_PREFIX);
    for byte in &digest[..24] {
        use std::fmt::Write as _;
        let _ = write!(&mut key, "{byte:02x}");
    }
    key
}

pub(super) fn configure_anthropic_wire(wire: AnthropicMessagesWire) -> AnthropicMessagesWire {
    wire.with_prompt_caching()
        .with_static_prefix_cache_ttl(CacheTtl::OneHour)
}

pub(super) fn anthropic_session_request(
    mut request: CompletionRequest,
    model: &str,
    thinking: Option<&str>,
) -> CompletionRequest {
    let mut options = std::mem::take(&mut request.options)
        .cache(CacheRetention::Short)
        .on_unsupported(OnUnsupported::Ignore);
    if let Some(level) = thinking {
        let facts = ModelFacts::default();
        let spec = facts.for_model("anthropic", model);
        let option = match spec.map(|s| &s.reasoning) {
            Some(support) if !support.supported() => None,
            Some(support)
                if support.budget().is_some() && support.levels().is_some_and(<[_]>::is_empty) =>
            {
                let tokens = match level {
                    "low" => Some(4096),
                    "medium" => Some(8192),
                    "high" => Some(16384),
                    "xhigh" | "max" => Some(24576),
                    _ => None,
                };
                tokens.map(|tokens| Reasoning::Budget { tokens })
            }
            _ => reasoning(level),
        };
        if let Some(option) = option {
            options = options.reasoning(option);
        }
    }
    request.options(options)
}

/// Keys a Chat Completions request by its session, so the provider routes every round of a turn
/// to the cache that holds its prefix.
pub(super) fn chat_session_request(
    mut request: CompletionRequest,
    session_id: Option<&str>,
) -> CompletionRequest {
    if let Some(session_id) = session_id {
        request.options = std::mem::take(&mut request.options)
            .cache_key(prompt_cache_key(session_id))
            .on_unsupported(OnUnsupported::Ignore);
    }
    request
}

fn openai_cache_retention(model_name: &str) -> Option<CacheRetention> {
    let lookup_name = model_name.rsplit('/').next().unwrap_or(model_name);
    let facts = ModelFacts::default();
    let spec = facts.for_model("openai", lookup_name)?;
    if spec.caching.retention.contains(&CacheRetention::Long) {
        Some(CacheRetention::Long)
    } else if spec.caching.retention.contains(&CacheRetention::Short) {
        Some(CacheRetention::Short)
    } else {
        None
    }
}

fn populate_openai_cache_points(request: &mut CompletionRequest) {
    let has_system = request
        .chat_history
        .iter()
        .any(|message| matches!(message.as_ref(), Message::System { .. }));
    let non_system_count = request
        .chat_history
        .iter()
        .filter(|message| !matches!(message.as_ref(), Message::System { .. }))
        .count();
    if has_system && !request.cache_points.contains(&CachePoint::System) {
        request.cache_points.push(CachePoint::System);
    }
    if non_system_count > 0 {
        let last_message = CachePoint::Messages(non_system_count);
        if !request.cache_points.contains(&last_message) {
            request.cache_points.push(last_message);
        }
    }
}

fn apply_openai_responses_caching(
    request: &mut CompletionRequest,
    model_name: &str,
    session_id: Option<&str>,
    mut options: GenerationOptions,
) -> GenerationOptions {
    options = options.on_unsupported(OnUnsupported::Ignore);
    if let Some(retention) = openai_cache_retention(model_name) {
        options = options.cache(retention);
    }
    if let Some(session_id) = session_id {
        options = options.cache_key(prompt_cache_key(session_id));
    }
    populate_openai_cache_points(request);
    options
}

pub(super) fn dedicated_responses_low_request(
    mut request: CompletionRequest,
    model_name: &str,
    session_id: Option<&str>,
) -> CompletionRequest {
    let options = std::mem::take(&mut request.options).reasoning(Reasoning::Effort(Effort::Low));
    let options = apply_openai_responses_caching(&mut request, model_name, session_id, options);
    request.options(options)
}

pub(super) fn openai_session_request(
    mut request: CompletionRequest,
    model_name: &str,
    thinking: Option<&str>,
    session_id: Option<&str>,
) -> CompletionRequest {
    let mut options = std::mem::take(&mut request.options);
    let mut detailed_summary = false;
    if let Some(value) = thinking.and_then(reasoning) {
        let lookup_name = model_name.rsplit('/').next().unwrap_or(model_name);
        let supported = ModelFacts::default()
            .for_model("openai", lookup_name)
            .map_or_else(
                || model_name.starts_with("gpt-5"),
                |spec| spec.reasoning.supported(),
            );
        if supported {
            options = options.reasoning(value);
            detailed_summary = thinking == Some("high");
        }
    }
    let options = apply_openai_responses_caching(&mut request, model_name, session_id, options);
    let request = request.options(options);
    if detailed_summary {
        request.opt(REASONING_SUMMARY, ReasoningSummary::Detailed)
    } else {
        request
    }
}

fn reasoning(level: &str) -> Option<Reasoning> {
    Some(match level {
        "low" => Reasoning::Effort(Effort::Low),
        "medium" => Reasoning::Effort(Effort::Medium),
        "high" => Reasoning::Effort(Effort::High),
        "xhigh" => Reasoning::Effort(Effort::XHigh),
        "max" => Reasoning::Effort(Effort::Max),
        _ => return None,
    })
}
