use crate::contracts::js_whitespace;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAccessTokenType;

impl std::fmt::Display for InvalidAccessTokenType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .write_str("GitLabIntegration: GITLAB_ACCESS_TOKEN_TYPE must be 'personal' or 'group'.")
    }
}

impl std::error::Error for InvalidAccessTokenType {}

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

pub fn scarlett_access_token_type(value: Option<&str>) -> AccessTokenType {
    match value {
        Some("group") => AccessTokenType::Group,
        _ => AccessTokenType::Personal,
    }
}
