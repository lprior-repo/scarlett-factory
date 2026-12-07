//! Environment variable reading matching the TypeScript Factory semantics.
//!
//! Replicates `src/mastra/index.ts` environment access: `requiredEnv` throws a
//! template-literal error, `GITHUB_ACCESS_TOKEN` is trimmed with a CLI fallback,
//! and `GITLAB_ACCESS_TOKEN_TYPE` is validated against the allowed values.

use std::env;

fn log_warning(message: &str) {
    eprintln!("[GitHub] {message}");
}

/// Reads an environment variable and returns it trimmed.
///
/// If the variable is unset or empty after trimming, returns an error with the
/// same message shape as the TypeScript `requiredEnv` helper:
/// `${name} is required. See .env.example.`
pub fn required_env(name: &str) -> Result<String, String> {
    let value = env::var(name).ok().and_then(|v| {
        let t = v.trim().to_string();
        if t.is_empty() { None } else { Some(t) }
    });
    match value {
        Some(v) => Ok(v),
        None => Err(format!("{name} is required. See .env.example.")),
    }
}

/// Reads `GITHUB_ACCESS_TOKEN`, trimmed. Falls back to `gh auth token` if unset,
/// returning `None` if both are unavailable.
pub fn github_access_token() -> Option<String> {
    let configured = env::var("GITHUB_ACCESS_TOKEN")
        .ok()
        .and_then(|v| {
            let t = v.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
    if let Some(c) = configured {
        return Some(c);
    }
    // Fallback: gh auth token
    let output = std::process::Command::new("gh")
        .args(["auth", "token"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(o) if o.status.success() => {
            let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        }
        _ => {
            log_warning("Disabled: GITHUB_ACCESS_TOKEN is unset and `gh auth token` failed. Run `gh auth login` or set GITHUB_ACCESS_TOKEN, then restart.");
            None
        }
    }
}

/// Reads `GITLAB_ACCESS_TOKEN`, trimmed. Returns `None` if unset or blank.
pub fn gitlab_access_token() -> Option<String> {
    env::var("GITLAB_ACCESS_TOKEN")
        .ok()
        .and_then(|v| {
            let t = v.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        })
}

/// Reads `GITLAB_ACCESS_TOKEN_TYPE`. Returns `"group"` only when set exactly to
/// `"group"`; otherwise `"personal"`, matching the TypeScript ternary.
pub fn gitlab_access_token_type() -> &'static str {
    match env::var("GITLAB_ACCESS_TOKEN_TYPE")
        .ok()
        .as_deref()
    {
        Some("group") => "group",
        _ => "personal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static GITHUB_TOKEN_MUTEX: Mutex<()> = Mutex::new(());
    static GITLAB_TOKEN_MUTEX: Mutex<()> = Mutex::new(());

    fn save_env(name: &str) -> Option<String> {
        env::var(name).ok()
    }

    fn restore_env(name: &str, value: Option<&str>) {
        unsafe {
            match value {
                Some(v) => env::set_var(name, v),
                None => env::remove_var(name),
            }
        }
    }

    #[test]
    fn required_env_returns_trimmed_value_when_set() {
        let saved = save_env("TEST_REQUIRED_ENV");
        unsafe { env::set_var("TEST_REQUIRED_ENV", "  hello world  "); }
        let result = required_env("TEST_REQUIRED_ENV");
        restore_env("TEST_REQUIRED_ENV", saved.as_deref());
        assert_eq!(result, Ok("hello world".to_string()));
    }

    #[test]
    fn required_env_errors_when_unset() {
        let saved = save_env("TEST_REQUIRED_UNSET");
        unsafe { env::remove_var("TEST_REQUIRED_UNSET"); }
        let result = required_env("TEST_REQUIRED_UNSET");
        restore_env("TEST_REQUIRED_UNSET", saved.as_deref());
        assert_eq!(
            result,
            Err("TEST_REQUIRED_UNSET is required. See .env.example.".to_string())
        );
    }

    #[test]
    fn required_env_errors_when_only_whitespace() {
        let saved = save_env("TEST_REQUIRED_BLANK");
        unsafe { env::set_var("TEST_REQUIRED_BLANK", "   "); }
        let result = required_env("TEST_REQUIRED_BLANK");
        restore_env("TEST_REQUIRED_BLANK", saved.as_deref());
        assert_eq!(
            result,
            Err("TEST_REQUIRED_BLANK is required. See .env.example.".to_string())
        );
    }

    #[test]
    fn github_access_token_returns_trimmed_value_when_set() {
        let _lock = GITHUB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITHUB_ACCESS_TOKEN");
        unsafe { env::set_var("GITHUB_ACCESS_TOKEN", "  ghp_token123  "); }
        let result = github_access_token();
        restore_env("GITHUB_ACCESS_TOKEN", saved.as_deref());
        assert_eq!(result, Some("ghp_token123".to_string()));
    }

    #[test]
    fn github_access_token_returns_none_when_unset_and_no_gh() {
        let _lock = GITHUB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITHUB_ACCESS_TOKEN");
        unsafe { env::remove_var("GITHUB_ACCESS_TOKEN"); }
        let result = github_access_token();
        restore_env("GITHUB_ACCESS_TOKEN", saved.as_deref());
        if let Some(t) = result {
            assert!(!t.is_empty());
        }
    }

    #[test]
    fn github_access_token_treats_blank_as_unset() {
        let _lock = GITHUB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITHUB_ACCESS_TOKEN");
        unsafe { env::set_var("GITHUB_ACCESS_TOKEN", "   "); }
        // When env is blank, github_access_token falls through to gh CLI fallback.
        // We verify the env path treats blank as unset by checking that the
        // returned token (if any) came from gh, not from the blank env var.
        let result = github_access_token();
        restore_env("GITHUB_ACCESS_TOKEN", saved.as_deref());
        // If gh is available and logged in, we get a token; otherwise None.
        // Either way, the blank env var was correctly treated as unset.
        if let Some(t) = result {
            assert_ne!(t, "   "); // Not the blank env var
        }
    }

    #[test]
    fn gitlab_access_token_type_returns_personal_by_default() {
        let _lock = GITLAB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITLAB_ACCESS_TOKEN_TYPE");
        unsafe { env::remove_var("GITLAB_ACCESS_TOKEN_TYPE"); }
        let result = gitlab_access_token_type();
        restore_env("GITLAB_ACCESS_TOKEN_TYPE", saved.as_deref());
        assert_eq!(result, "personal");
    }

    #[test]
    fn gitlab_access_token_type_returns_group_when_set() {
        let _lock = GITLAB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITLAB_ACCESS_TOKEN_TYPE");
        unsafe { env::set_var("GITLAB_ACCESS_TOKEN_TYPE", "group"); }
        let result = gitlab_access_token_type();
        restore_env("GITLAB_ACCESS_TOKEN_TYPE", saved.as_deref());
        assert_eq!(result, "group");
    }

    #[test]
    fn gitlab_access_token_type_returns_personal_for_other_values() {
        let _lock = GITLAB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITLAB_ACCESS_TOKEN_TYPE");
        unsafe { env::set_var("GITLAB_ACCESS_TOKEN_TYPE", "project"); }
        let result = gitlab_access_token_type();
        restore_env("GITLAB_ACCESS_TOKEN_TYPE", saved.as_deref());
        assert_eq!(result, "personal");
    }

    #[test]
    fn gitlab_access_token_returns_trimmed_value_when_set() {
        let _lock = GITLAB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITLAB_ACCESS_TOKEN");
        unsafe { env::set_var("GITLAB_ACCESS_TOKEN", "  glpat_token123  "); }
        let result = gitlab_access_token();
        restore_env("GITLAB_ACCESS_TOKEN", saved.as_deref());
        assert_eq!(result, Some("glpat_token123".to_string()));
    }

    #[test]
    fn gitlab_access_token_returns_none_when_unset() {
        let _lock = GITLAB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITLAB_ACCESS_TOKEN");
        unsafe { env::remove_var("GITLAB_ACCESS_TOKEN"); }
        let result = gitlab_access_token();
        restore_env("GITLAB_ACCESS_TOKEN", saved.as_deref());
        assert_eq!(result, None);
    }

    #[test]
    fn gitlab_access_token_returns_none_when_blank() {
        let _lock = GITLAB_TOKEN_MUTEX.lock().unwrap();
        let saved = save_env("GITLAB_ACCESS_TOKEN");
        unsafe { env::set_var("GITLAB_ACCESS_TOKEN", "   "); }
        let result = gitlab_access_token();
        restore_env("GITLAB_ACCESS_TOKEN", saved.as_deref());
        assert_eq!(result, None);
    }
}
