//! Source-control configuration mirroring `src/mastra/index.ts` `sourceControlIntegrations()`.
//!
//! Environment access goes through an injected lookup so the production path
//! and the tests run the same function. `requiredEnv` errors carry the same
//! message as the TypeScript helper, and the GitHub CLI fallback is injected too.

/// GitHub authentication, mirroring `index.ts` lines 41-58.
#[derive(Clone)]
pub enum GithubAuth {
    /// App mode: all five `GITHUB_APP_*` keys are required.
    App {
        app_id: String,
        private_key: String,
        client_id: String,
        client_secret: String,
        slug: String,
        webhook_secret: Option<String>,
    },
    /// Token mode: `GITHUB_ACCESS_TOKEN`, else the `gh auth token` CLI login.
    Token(String),
}

/// GitLab token type, mirroring `index.ts` line 78.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GitlabTokenType {
    Personal,
    Group,
}

/// GitLab authentication, mirroring `index.ts` lines 75-83.
#[derive(Clone)]
pub struct GitlabAuth {
    pub access_token: String,
    pub token_type: GitlabTokenType,
    pub base_url: Option<String>,
    pub webhook_secret: Option<String>,
}

/// Source-control configuration built once at startup.
#[derive(Clone)]
pub struct SourceControlConfig {
    pub github: Option<GithubAuth>,
    pub gitlab: Option<GitlabAuth>,
}

const GITHUB_APP_KEYS: [&str; 5] = [
    "GITHUB_APP_ID",
    "GITHUB_APP_PRIVATE_KEY",
    "GITHUB_APP_CLIENT_ID",
    "GITHUB_APP_CLIENT_SECRET",
    "GITHUB_APP_SLUG",
];

/// The `requiredEnv` error text from `index.ts` line 17.
pub fn required_message(name: &str) -> String {
    format!("{name} is required. See .env.example.")
}

/// `process.env[name]?.trim()`, with blank values treated as unset.
fn trimmed(lookup: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    lookup(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// `requiredEnv(name)`: a trimmed, non-blank value or the TypeScript error.
fn required(lookup: &impl Fn(&str) -> Option<String>, name: &str) -> Result<String, String> {
    trimmed(lookup, name).ok_or_else(|| required_message(name))
}

/// Builds the source-control configuration from `lookup` (environment access)
/// and `gh_auth_token` (the `gh auth token` fallback, run only in token mode
/// without `GITHUB_ACCESS_TOKEN`).
///
/// - Any non-blank `GITHUB_APP_*` key selects App mode, where every key is required.
/// - Otherwise token mode uses `GITHUB_ACCESS_TOKEN`, then the CLI. A CLI failure
///   logs a warning without its output, since the output may contain the token.
/// - `GITLAB_ACCESS_TOKEN` enables GitLab; only the exact value `group` selects group tokens.
pub fn build_source_control_config(
    lookup: impl Fn(&str) -> Option<String>,
    gh_auth_token: impl FnOnce() -> Result<String, ()>,
) -> Result<SourceControlConfig, String> {
    let github = if GITHUB_APP_KEYS
        .iter()
        .any(|key| trimmed(&lookup, key).is_some())
    {
        let app_id = required(&lookup, "GITHUB_APP_ID")?;
        let private_key = required(&lookup, "GITHUB_APP_PRIVATE_KEY")?;
        let client_id = required(&lookup, "GITHUB_APP_CLIENT_ID")?;
        let client_secret = required(&lookup, "GITHUB_APP_CLIENT_SECRET")?;
        let slug = required(&lookup, "GITHUB_APP_SLUG")?;
        Some(GithubAuth::App {
            app_id,
            private_key,
            client_id,
            client_secret,
            slug,
            webhook_secret: lookup("GITHUB_APP_WEBHOOK_SECRET")
                .map(|value| value.trim().to_string()),
        })
    } else if let Some(token) = trimmed(&lookup, "GITHUB_ACCESS_TOKEN") {
        Some(GithubAuth::Token(token))
    } else {
        match gh_auth_token() {
            Ok(output) => {
                let token = output.trim();
                (!token.is_empty()).then(|| GithubAuth::Token(token.to_string()))
            }
            Err(()) => {
                eprintln!(
                    "[GitHub] Disabled: GITHUB_ACCESS_TOKEN is unset and `gh auth token` failed. Run `gh auth login` or set GITHUB_ACCESS_TOKEN, then restart."
                );
                None
            }
        }
    };

    let gitlab = trimmed(&lookup, "GITLAB_ACCESS_TOKEN").map(|access_token| GitlabAuth {
        access_token,
        token_type: if lookup("GITLAB_ACCESS_TOKEN_TYPE").as_deref() == Some("group") {
            GitlabTokenType::Group
        } else {
            GitlabTokenType::Personal
        },
        base_url: lookup("GITLAB_BASE_URL"),
        webhook_secret: lookup("GITLAB_WEBHOOK_SECRET"),
    });

    Ok(SourceControlConfig { github, gitlab })
}

/// Runs `gh auth token` for the token-mode fallback. `Err` means the CLI could not
/// run or exited unsuccessfully; its stderr is discarded because it could hold a token.
pub fn gh_cli_auth_token() -> Result<String, ()> {
    let output = std::process::Command::new("gh")
        .args(["auth", "token"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(drop)?;
    if !output.status.success() {
        return Err(());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_from<'a>(
        pairs: &'a [(&'static str, &'static str)],
    ) -> impl Fn(&str) -> Option<String> + 'a {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    }

    fn no_gh() -> Result<String, ()> {
        panic!("gh auth token must not run when the environment supplies a token")
    }

    const APP_KEYS: [(&str, &str); 6] = [
        ("GITHUB_APP_ID", "12345"),
        ("GITHUB_APP_PRIVATE_KEY", "key-content"),
        ("GITHUB_APP_CLIENT_ID", "client-123"),
        ("GITHUB_APP_CLIENT_SECRET", "client-secret"),
        ("GITHUB_APP_SLUG", "my-app"),
        ("GITHUB_APP_WEBHOOK_SECRET", "  wh-secret  "),
    ];

    #[test]
    fn app_mode_reads_all_keys_and_trims_webhook_secret() {
        let config = build_source_control_config(env_from(&APP_KEYS), no_gh).unwrap();
        let Some(GithubAuth::App {
            app_id,
            private_key,
            client_id,
            client_secret,
            slug,
            webhook_secret,
        }) = config.github
        else {
            panic!("expected GitHub App mode");
        };
        assert_eq!(app_id, "12345");
        assert_eq!(private_key, "key-content");
        assert_eq!(client_id, "client-123");
        assert_eq!(client_secret, "client-secret");
        assert_eq!(slug, "my-app");
        assert_eq!(webhook_secret.as_deref(), Some("wh-secret"));
    }

    #[test]
    fn partial_app_keys_fail_with_the_first_missing_required_env() {
        let pairs = [
            ("GITHUB_APP_ID", "12345"),
            ("GITHUB_APP_CLIENT_ID", "client-123"),
        ];
        let error = build_source_control_config(env_from(&pairs), no_gh).err();
        assert_eq!(
            error.as_deref(),
            Some("GITHUB_APP_PRIVATE_KEY is required. See .env.example.")
        );
    }

    #[test]
    fn blank_app_key_does_not_select_app_mode() {
        let pairs = [
            ("GITHUB_APP_ID", "   "),
            ("GITHUB_ACCESS_TOKEN", "ghp_token"),
        ];
        let config = build_source_control_config(env_from(&pairs), no_gh).unwrap();
        assert!(matches!(config.github, Some(GithubAuth::Token(token)) if token == "ghp_token"));
    }

    #[test]
    fn token_mode_trims_configured_token_and_skips_cli() {
        let pairs = [("GITHUB_ACCESS_TOKEN", "  ghp_token123  ")];
        let config = build_source_control_config(env_from(&pairs), no_gh).unwrap();
        assert!(matches!(config.github, Some(GithubAuth::Token(token)) if token == "ghp_token123"));
    }

    #[test]
    fn token_mode_falls_back_to_gh_cli_token() {
        let config =
            build_source_control_config(env_from(&[]), || Ok(" gho_cli\n".to_string())).unwrap();
        assert!(matches!(config.github, Some(GithubAuth::Token(token)) if token == "gho_cli"));
    }

    #[test]
    fn token_mode_without_any_token_disables_github() {
        let config = build_source_control_config(env_from(&[]), || Err(())).unwrap();
        assert!(config.github.is_none());
    }

    #[test]
    fn gitlab_defaults_to_personal_token_with_raw_base_url() {
        let pairs = [
            ("GITLAB_ACCESS_TOKEN", " glpat_token "),
            ("GITLAB_BASE_URL", "https://gitlab.example.com"),
        ];
        let config =
            build_source_control_config(env_from(&pairs), || Ok("gho_cli".to_string())).unwrap();
        let gitlab = config.gitlab.expect("GitLab enabled");
        assert_eq!(gitlab.access_token, "glpat_token");
        assert!(gitlab.token_type == GitlabTokenType::Personal);
        assert_eq!(
            gitlab.base_url.as_deref(),
            Some("https://gitlab.example.com")
        );
        assert!(gitlab.webhook_secret.is_none());
    }

    #[test]
    fn gitlab_group_type_requires_exact_group_value() {
        let group = [
            ("GITLAB_ACCESS_TOKEN", "glpat_token"),
            ("GITLAB_ACCESS_TOKEN_TYPE", "group"),
            ("GITLAB_WEBHOOK_SECRET", "wh-secret"),
        ];
        let gitlab = build_source_control_config(env_from(&group), || Ok("gho_cli".to_string()))
            .unwrap()
            .gitlab
            .expect("GitLab enabled");
        assert!(gitlab.token_type == GitlabTokenType::Group);
        assert_eq!(gitlab.webhook_secret.as_deref(), Some("wh-secret"));

        let mixed_case = [
            ("GITLAB_ACCESS_TOKEN", "glpat_token"),
            ("GITLAB_ACCESS_TOKEN_TYPE", "Group"),
        ];
        let gitlab =
            build_source_control_config(env_from(&mixed_case), || Ok("gho_cli".to_string()))
                .unwrap()
                .gitlab
                .expect("GitLab enabled");
        assert!(gitlab.token_type == GitlabTokenType::Personal);
    }

    #[test]
    fn blank_gitlab_token_disables_gitlab() {
        let pairs = [
            ("GITLAB_ACCESS_TOKEN", "   "),
            ("GITHUB_ACCESS_TOKEN", "ghp_token"),
        ];
        let config = build_source_control_config(env_from(&pairs), no_gh).unwrap();
        assert!(config.gitlab.is_none());
    }
}
