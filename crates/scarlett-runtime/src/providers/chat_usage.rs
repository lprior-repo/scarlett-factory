use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheTokenCounts {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub long_cache_write: Option<u64>,
}

fn count(usage: &Value, path: &str) -> Option<u64> {
    usage.pointer(path)?.as_u64()
}

pub fn chat_token_counts(usage: &Value) -> CacheTokenCounts {
    let cache_read = count(usage, "/prompt_tokens_details/cached_tokens");
    let cache_write = count(usage, "/prompt_tokens_details/cache_write_tokens");
    let long_cache_write = count(usage, "/prompt_tokens_details/long_cache_write_tokens");
    let reasoning = count(usage, "/completion_tokens_details/reasoning_tokens");
    CacheTokenCounts {
        input: count(usage, "/prompt_tokens").map(|input| {
            input
                .saturating_sub(cache_read.unwrap_or(0))
                .saturating_sub(cache_write.unwrap_or(0))
        }),
        output: count(usage, "/completion_tokens")
            .map(|output| output.saturating_sub(reasoning.unwrap_or(0))),
        reasoning,
        cache_read,
        cache_write,
        long_cache_write,
    }
}
