//! Pure ports of the pinned Mastra provider model-ID parsing rules.

/// Splits at the first slash only when both resulting pieces are non-empty.
///
/// Pinned source: `@mastra/core/dist/provider-registry-B9YvVrng.js`,
/// `parseModelString` at lines 24899–24913 (exported as `u`).
pub fn parse_model_string(model_string: &str) -> (Option<&str>, &str) {
    match model_string.split_once('/') {
        Some((provider, model_id)) if !provider.is_empty() && !model_id.is_empty() => {
            (Some(provider), model_id)
        }
        _ => (None, model_string),
    }
}

/// Resolves an AWS Bedrock model ID to its vendor and short ID.
///
/// Pinned source: `@mastra/core/dist/provider-registry-B9YvVrng.js`.
pub fn resolve_bedrock_vendor_model(model_id: &str) -> (Option<&'static str>, &str) {
    let without_region = match [
        "global.", "us-gov.", "us.", "eu.", "apac.", "jp.", "au.", "in.",
    ]
    .iter()
    .find_map(|region| model_id.strip_prefix(region))
    {
        Some(model) => model,
        None => model_id,
    };

    let explicit_openai_gpt_oss = without_region.starts_with("openai.gpt-oss-");
    let vendor_segments = [
        ("anthropic.", "anthropic"),
        ("xai.", "xai"),
        ("meta.", "meta"),
        ("amazon.", "amazon"),
        ("cohere.", "cohere"),
        ("mistral.", "mistral"),
        ("ai21.", "ai21"),
        ("deepseek.", "deepseek"),
        ("openai.", "openai"),
    ];
    if !explicit_openai_gpt_oss
        && let Some((vendor, short_id)) = vendor_segments.iter().find_map(|(segment, vendor)| {
            let short_id = without_region.strip_prefix(segment)?;
            // JavaScript's `.` does not match these four line terminators.
            (!short_id.is_empty() && !short_id.contains(['\r', '\n', '\u{2028}', '\u{2029}']))
                .then_some((*vendor, short_id))
        })
    {
        return (Some(vendor), short_id);
    }

    if let Some(vendor) = [
        (&["claude"][..], "anthropic"),
        (&["grok"][..], "xai"),
        (&["llama"][..], "meta"),
        (&["nova", "titan"][..], "amazon"),
        (&["command"][..], "cohere"),
        (&["mistral", "mixtral", "pixtral"][..], "mistral"),
        (&["jamba"][..], "ai21"),
        (&["deepseek"][..], "deepseek"),
    ]
    .iter()
    .find_map(|(prefixes, vendor)| {
        prefixes
            .iter()
            .any(|prefix| without_region.starts_with(prefix))
            .then_some(*vendor)
    }) {
        return (Some(vendor), without_region);
    }

    (None, without_region)
}
