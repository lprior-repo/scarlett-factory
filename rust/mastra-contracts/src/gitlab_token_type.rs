//! GitLab access-token type selection in the integration SDK and Scarlett wrapper.

use crate::js_whitespace;

/// The two token scopes accepted by the GitLab integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessTokenType {
    Personal,
    Group,
}

impl AccessTokenType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Group => "group",
        }
    }
}

/// The selected nonempty SDK value was neither `personal` nor `group`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAccessTokenType;

impl std::fmt::Display for InvalidAccessTokenType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .write_str("GitLabIntegration: GITLAB_ACCESS_TOKEN_TYPE must be 'personal' or 'group'.")
    }
}

impl std::error::Error for InvalidAccessTokenType {}

/// Explicit configuration wins over the environment, including when empty.
pub fn sdk_access_token_type(
    explicit_config: Option<&str>,
    environment: Option<&str>,
) -> Result<AccessTokenType, InvalidAccessTokenType> {
    let value = explicit_config
        .or(environment)
        .unwrap_or_default()
        .trim_matches(js_whitespace);
    if value.is_empty() || value.eq_ignore_ascii_case("personal") {
        Ok(AccessTokenType::Personal)
    } else if value.eq_ignore_ascii_case("group") {
        Ok(AccessTokenType::Group)
    } else {
        Err(InvalidAccessTokenType)
    }
}

/// Mirrors Scarlett's wrapper projection exactly: only the untrimmed, lowercase
/// string `group` selects group scope; all other values select personal scope.
pub fn scarlett_access_token_type(value: Option<&str>) -> AccessTokenType {
    match value {
        Some("group") => AccessTokenType::Group,
        _ => AccessTokenType::Personal,
    }
}
