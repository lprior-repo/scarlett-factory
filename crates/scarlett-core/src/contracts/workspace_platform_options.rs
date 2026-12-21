#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxProvider {
    Railway,
    E2b,
}

impl SandboxProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Railway => "railway",
            Self::E2b => "e2b",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolveError {
    InvalidSandboxProvider,
    MissingAccessToken,
    MissingProjectId,
    MissingWorkspaceProxyUrl,
}

impl ResolveError {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidSandboxProvider => {
                "SANDBOX_PROVIDER must be either \"railway\" or \"e2b\""
            }
            Self::MissingAccessToken => "accessToken is required",
            Self::MissingProjectId => "projectId is required",
            Self::MissingWorkspaceProxyUrl => "workspaceProxyUrl is required",
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ResolveError {}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct Environment<'a> {
    pub sandbox_provider: Option<&'a str>,
    pub platform_access_token: Option<&'a str>,
    pub platform_secret_key: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub workspace_proxy_url: Option<&'a str>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct PlatformOptionsInput<'a> {
    pub access_token: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub acting_user_id: Option<&'a str>,
    pub sandbox_provider: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ResolvedPlatformOptions<'a> {
    pub access_token: &'a str,
    pub project_id: &'a str,
    pub acting_user_id: Option<&'a str>,
    pub proxy_url: &'a str,
    pub sandbox_provider: SandboxProvider,
    pub session_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
}

pub fn resolve_sandbox_provider(value: Option<&str>) -> Result<SandboxProvider, ResolveError> {
    let provider = value
        .map(js_trim)
        .filter(|value| !value.is_empty())
        .map_or("e2b", |value| value);
    match provider {
        "railway" => Ok(SandboxProvider::Railway),
        "e2b" => Ok(SandboxProvider::E2b),
        _ => Err(ResolveError::InvalidSandboxProvider),
    }
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(crate::contracts::js_whitespace)
}

pub fn resolve_platform_options<'a>(
    options: PlatformOptionsInput<'a>,
    environment: Environment<'a>,
) -> Result<ResolvedPlatformOptions<'a>, ResolveError> {
    let configured_provider = options.sandbox_provider.or(environment.sandbox_provider);
    let access_token = options.access_token.or_else(|| {
        environment
            .platform_access_token
            .map(js_trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                environment
                    .platform_secret_key
                    .map(js_trim)
                    .filter(|value| !value.is_empty())
            })
    });
    let access_token = require_option(access_token, ResolveError::MissingAccessToken)?;
    let project_id = require_option(
        options.project_id.or(environment.project_id),
        ResolveError::MissingProjectId,
    )?;
    let proxy_url = resolve_proxy_url(environment)?;
    let acting_user_id = options
        .acting_user_id
        .map(js_trim)
        .filter(|value| !value.is_empty());
    let sandbox_provider = resolve_sandbox_provider(configured_provider)?;

    Ok(ResolvedPlatformOptions {
        access_token,
        project_id,
        acting_user_id,
        proxy_url,
        sandbox_provider,
        session_id: options.session_id,
        thread_id: options.thread_id,
    })
}

fn require_option(value: Option<&str>, error: ResolveError) -> Result<&str, ResolveError> {
    value.filter(|value| !value.is_empty()).ok_or(error)
}

fn resolve_proxy_url(environment: Environment<'_>) -> Result<&str, ResolveError> {
    let proxy_url = environment
        .workspace_proxy_url
        .map(js_trim)
        .filter(|value| !value.is_empty())
        .ok_or(ResolveError::MissingWorkspaceProxyUrl)?;
    Ok(proxy_url.strip_suffix('/').map_or(proxy_url, |value| value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_defaults_trims_and_refuses_unknown_values() {
        assert_eq!(resolve_sandbox_provider(None), Ok(SandboxProvider::E2b));
        assert_eq!(
            resolve_sandbox_provider(Some("  ")),
            Ok(SandboxProvider::E2b)
        );
        assert_eq!(
            resolve_sandbox_provider(Some(" railway ")),
            Ok(SandboxProvider::Railway)
        );
        assert_eq!(
            resolve_sandbox_provider(Some("docker")),
            Err(ResolveError::InvalidSandboxProvider)
        );
    }

    #[test]
    fn options_override_environment_and_environment_supplies_defaults() {
        let result = resolve_platform_options(
            PlatformOptionsInput {
                access_token: Some("opts-token"),
                project_id: Some("opts-project"),
                sandbox_provider: Some(" railway "),
                ..PlatformOptionsInput::default()
            },
            Environment {
                sandbox_provider: Some("e2b"),
                platform_access_token: Some("env-token"),
                project_id: Some("env-project"),
                workspace_proxy_url: Some(" https://override.example/// "),
                ..Environment::default()
            },
        );
        assert!(
            result
                == Ok(ResolvedPlatformOptions {
                    access_token: "opts-token",
                    project_id: "opts-project",
                    acting_user_id: None,
                    proxy_url: "https://override.example//",
                    sandbox_provider: SandboxProvider::Railway,
                    session_id: None,
                    thread_id: None,
                })
        );

        let fallback = resolve_platform_options(
            PlatformOptionsInput::default(),
            Environment {
                platform_secret_key: Some(" secret "),
                project_id: Some("project"),
                sandbox_provider: Some(" railway "),
                workspace_proxy_url: Some(" https://operator.workspace.example/ "),
                ..Environment::default()
            },
        );
        assert!(
            fallback.map(|resolved| (
                resolved.access_token,
                resolved.proxy_url,
                resolved.sandbox_provider
            )) == Ok((
                "secret",
                "https://operator.workspace.example",
                SandboxProvider::Railway
            ))
        );
    }

    #[test]
    fn empty_explicit_credentials_refuse_instead_of_falling_back() {
        let result = resolve_platform_options(
            PlatformOptionsInput {
                access_token: Some(""),
                project_id: Some("p"),
                ..PlatformOptionsInput::default()
            },
            Environment {
                platform_access_token: Some("env-token"),
                ..Environment::default()
            },
        );
        assert!(matches!(result, Err(ResolveError::MissingAccessToken)));

        let result = resolve_platform_options(
            PlatformOptionsInput {
                access_token: Some("t"),
                project_id: Some(""),
                ..PlatformOptionsInput::default()
            },
            Environment {
                project_id: Some("env-project"),
                ..Environment::default()
            },
        );
        assert!(matches!(result, Err(ResolveError::MissingProjectId)));
    }

    #[test]
    fn missing_proxy_endpoint_fails_closed() {
        let result = resolve_platform_options(
            PlatformOptionsInput {
                access_token: Some("t"),
                project_id: Some("p"),
                ..PlatformOptionsInput::default()
            },
            Environment::default(),
        );
        assert!(matches!(
            result,
            Err(ResolveError::MissingWorkspaceProxyUrl)
        ));

        let blank_endpoint = resolve_platform_options(
            PlatformOptionsInput {
                access_token: Some("t"),
                project_id: Some("p"),
                ..PlatformOptionsInput::default()
            },
            Environment {
                workspace_proxy_url: Some(" \t "),
                ..Environment::default()
            },
        );
        assert!(matches!(
            blank_endpoint,
            Err(ResolveError::MissingWorkspaceProxyUrl)
        ));
    }

    #[test]
    fn explicit_native_proxy_endpoint_and_optional_identity_are_preserved() {
        let result = resolve_platform_options(
            PlatformOptionsInput {
                access_token: Some("t"),
                project_id: Some("p"),
                acting_user_id: Some(" user-1 "),
                session_id: Some("s"),
                thread_id: Some("th"),
                ..PlatformOptionsInput::default()
            },
            Environment {
                workspace_proxy_url: Some(" https://workspace.operator.example/api/// "),
                ..Environment::default()
            },
        );
        assert!(
            result.map(|resolved| (
                resolved.acting_user_id,
                resolved.proxy_url,
                resolved.session_id,
                resolved.thread_id
            )) == Ok((
                Some("user-1"),
                "https://workspace.operator.example/api//",
                Some("s"),
                Some("th")
            ))
        );
    }
}
