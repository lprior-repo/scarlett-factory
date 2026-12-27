pub const KIMI_CODING_CREDENTIAL_ID: &str = "kimi-for-coding";
pub const KIMI_CODING_PROVIDER_ID: &str = "kimi-code-plan-cn";

pub fn normalize_legacy_provider_id(provider_id: &str) -> &str {
    if provider_id == KIMI_CODING_CREDENTIAL_ID {
        KIMI_CODING_PROVIDER_ID
    } else {
        provider_id
    }
}
