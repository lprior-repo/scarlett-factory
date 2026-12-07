//! Dispatch failure classification, retry timing, and error sanitizing for Factory decisions and
//! pending starts. Ported from `rules/dispatch-errors.js` and the failure helpers in `rules/dispatcher.js`.

use std::sync::OnceLock;

use regex::Regex;

pub const MAX_ERROR_LENGTH: usize = 512;
pub const MAX_BACKOFF_MS: i64 = 60_000;
pub const MAX_ATTEMPTS: i64 = 5;
const RUN_INCOMPLETE_MAX_ATTEMPTS: i64 = 2;
const REDACTED: &str = "[redacted]";

/// Every failure code a dispatch can settle with. `Unknown` is what a non-dispatch error maps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FailureCode {
    SessionUnavailable,
    SourceControlMissing,
    SourceRepositoryMissing,
    SourceRepositoryAmbiguous,
    UnsupportedProviderItem,
    NotificationDeliveryFailed,
    RunTerminalEventMissing,
    RunIncomplete,
    SkillDeliveryAmbiguous,
    RunOverdue,
    PlanApprovalLimit,
    RepositoryGitMissing,
    RepositorySandboxUnresponsive,
    RepositoryEgressBlocked,
    RepositoryCloneFailed,
    RepositoryPullFailed,
    RepositoryPushFailed,
    RepositoryCommitFailed,
    RepositoryCliMissing,
    RepositoryPrFailed,
    RunConfigurationInvalid,
    RunCredentialsUnavailable,
    RunUserUnauthenticated,
    FactoryOrgKeyMissing,
    RunFailed,
    Unknown,
    PlanAwaitingApproval,
    RunAwaitingInput,
}

/// Retry policy and operator label for one failure code (`FAILURE_METADATA`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureMetadata {
    pub can_retry: bool,
    /// `None` is the JS default (`autoRetry` unset), which is treated as retryable automatically.
    pub auto_retry: Option<bool>,
    pub label: &'static str,
}

impl FailureCode {
    pub const ALL: [FailureCode; 28] = [
        Self::SessionUnavailable,
        Self::SourceControlMissing,
        Self::SourceRepositoryMissing,
        Self::SourceRepositoryAmbiguous,
        Self::UnsupportedProviderItem,
        Self::NotificationDeliveryFailed,
        Self::RunTerminalEventMissing,
        Self::RunIncomplete,
        Self::SkillDeliveryAmbiguous,
        Self::RunOverdue,
        Self::PlanApprovalLimit,
        Self::RepositoryGitMissing,
        Self::RepositorySandboxUnresponsive,
        Self::RepositoryEgressBlocked,
        Self::RepositoryCloneFailed,
        Self::RepositoryPullFailed,
        Self::RepositoryPushFailed,
        Self::RepositoryCommitFailed,
        Self::RepositoryCliMissing,
        Self::RepositoryPrFailed,
        Self::RunConfigurationInvalid,
        Self::RunCredentialsUnavailable,
        Self::RunUserUnauthenticated,
        Self::FactoryOrgKeyMissing,
        Self::RunFailed,
        Self::Unknown,
        Self::PlanAwaitingApproval,
        Self::RunAwaitingInput,
    ];

    /// The stable wire string stored in `failure_code`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionUnavailable => "session_unavailable",
            Self::SourceControlMissing => "source_control_missing",
            Self::SourceRepositoryMissing => "source_repository_missing",
            Self::SourceRepositoryAmbiguous => "source_repository_ambiguous",
            Self::UnsupportedProviderItem => "unsupported_provider_item",
            Self::NotificationDeliveryFailed => "notification_delivery_failed",
            Self::RunTerminalEventMissing => "run_terminal_event_missing",
            Self::RunIncomplete => "run_incomplete",
            Self::SkillDeliveryAmbiguous => "skill_delivery_ambiguous",
            Self::RunOverdue => "run_overdue",
            Self::PlanApprovalLimit => "plan_approval_limit",
            Self::RepositoryGitMissing => "repository_git_missing",
            Self::RepositorySandboxUnresponsive => "repository_sandbox_unresponsive",
            Self::RepositoryEgressBlocked => "repository_egress_blocked",
            Self::RepositoryCloneFailed => "repository_clone_failed",
            Self::RepositoryPullFailed => "repository_pull_failed",
            Self::RepositoryPushFailed => "repository_push_failed",
            Self::RepositoryCommitFailed => "repository_commit_failed",
            Self::RepositoryCliMissing => "repository_cli_missing",
            Self::RepositoryPrFailed => "repository_pr_failed",
            Self::RunConfigurationInvalid => "run_configuration_invalid",
            Self::RunCredentialsUnavailable => "run_credentials_unavailable",
            Self::RunUserUnauthenticated => "run_user_unauthenticated",
            Self::FactoryOrgKeyMissing => "factory_org_key_missing",
            Self::RunFailed => "run_failed",
            Self::Unknown => "unknown",
            Self::PlanAwaitingApproval => "plan_awaiting_approval",
            Self::RunAwaitingInput => "run_awaiting_input",
        }
    }

    /// Parses a stored `failure_code`; `None` for strings no dispatch can produce.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.as_str() == value)
    }

    pub const fn metadata(self) -> FailureMetadata {
        use FailureCode::*;
        let (can_retry, auto_retry, label) = match self {
            SessionUnavailable => (true, None, "Factory session unavailable"),
            SourceControlMissing => (true, None, "Source-control connection unavailable"),
            SourceRepositoryMissing => (true, None, "Source repository unavailable"),
            SourceRepositoryAmbiguous => (true, None, "Work item repository unresolved"),
            UnsupportedProviderItem => (false, None, "Unsupported provider work item"),
            NotificationDeliveryFailed => (true, None, "Factory message delivery failed"),
            RunTerminalEventMissing => (false, None, "Agent run terminal event was not observed"),
            RunIncomplete => (
                true,
                None,
                "Agent run ended before completing the working phase",
            ),
            SkillDeliveryAmbiguous => {
                (false, None, "Factory skill delivery could not be confirmed")
            }
            RunOverdue => (false, None, "Agent run is overdue"),
            PlanApprovalLimit => (
                false,
                None,
                "Agent kept resubmitting its plan past the approval limit",
            ),
            RepositoryGitMissing => (false, None, "Git is unavailable in the workspace"),
            RepositorySandboxUnresponsive => (true, None, "Workspace sandbox stopped responding"),
            RepositoryEgressBlocked => (false, None, "Repository network access is blocked"),
            RepositoryCloneFailed => (true, None, "Repository clone failed"),
            RepositoryPullFailed => (true, None, "Repository update failed"),
            RepositoryPushFailed => (true, None, "Repository push failed"),
            RepositoryCommitFailed => (true, None, "Repository commit failed"),
            RepositoryCliMissing => (false, None, "GitHub CLI is unavailable in the workspace"),
            RepositoryPrFailed => (true, None, "Pull request creation failed"),
            RunConfigurationInvalid => (false, None, "Run configuration rejected by provider"),
            RunCredentialsUnavailable => (true, None, "Model credentials unavailable for the run"),
            RunUserUnauthenticated => (false, None, "Run started without an authenticated user"),
            FactoryOrgKeyMissing => (
                true,
                Some(false),
                "Add an organization model key to run this automatically",
            ),
            RunFailed => (true, None, "Agent run ended in error"),
            Unknown => (true, None, "Factory automation failed"),
            PlanAwaitingApproval => (false, None, "Plan waiting for review"),
            RunAwaitingInput => (false, None, "Agent is waiting for an answer"),
        };
        FailureMetadata {
            can_retry,
            auto_retry,
            label,
        }
    }
}

/// `isTerminalFailure`: a failure settles for good once attempts run out, or the code forbids a retry.
pub fn is_terminal_failure(attempts: i64, code: FailureCode) -> bool {
    let limit = match code {
        FailureCode::RunIncomplete => RUN_INCOMPLETE_MAX_ATTEMPTS,
        _ => MAX_ATTEMPTS,
    };
    let metadata = code.metadata();
    attempts >= limit || !metadata.can_retry || metadata.auto_retry == Some(false)
}

/// `retryAt`: exponential backoff from one second, capped at one minute, in epoch milliseconds.
pub fn retry_at_ms(now_ms: i64, attempts: i64) -> i64 {
    let exponent = (attempts - 1).clamp(0, 20) as u32;
    let delay = (1_000_i64 << exponent).min(MAX_BACKOFF_MS);
    now_ms.saturating_add(delay)
}

struct Patterns {
    key_token: Regex,
    secret_run: Regex,
    grouped_run: Regex,
    credential_pair: Regex,
}

fn patterns() -> Result<&'static Patterns, &'static regex::Error> {
    static PATTERNS: OnceLock<Result<Patterns, regex::Error>> = OnceLock::new();
    PATTERNS
        .get_or_init(|| {
            Ok(Patterns {
                key_token: Regex::new(
                    r"(?-u:\b)(?:sk-[A-Za-z0-9_-]{3,}|gh[pousr]_[A-Za-z0-9]{10,}|github_pat_[A-Za-z0-9_]{10,}|xox[abprs]-[A-Za-z0-9-]{10,})",
                )?,
                secret_run: Regex::new(r"(?-u:\b)[A-Za-z0-9_+=/-]{24,}")?,
                grouped_run: Regex::new(r"[A-Za-z0-9_+=-]{24,}")?,
                credential_pair: Regex::new(
                    r"(?i)(?-u:\b)(?:bearer|token|api[-_ ]?key|authorization)\s*[:=]?\s*(?:bearer\s+)?[^\s,;]+",
                )?,
            })
        })
        .as_ref()
}

fn has_ascii(token: &str, predicate: fn(&char) -> bool) -> bool {
    token.chars().any(|c| c.is_ascii() && predicate(&c))
}

/// `looksLikeSecret`: mixed case and a digit, with a 16+ character alphanumeric run.
fn looks_like_secret(token: &str) -> bool {
    let mut run = 0usize;
    let mut long_run = false;
    for c in token.chars() {
        if c.is_ascii_alphanumeric() {
            run += 1;
            long_run |= run >= 16;
        } else {
            run = 0;
        }
    }
    has_ascii(token, char::is_ascii_uppercase)
        && has_ascii(token, char::is_ascii_lowercase)
        && has_ascii(token, char::is_ascii_digit)
        && long_run
}

/// `/^[A-Za-z][a-z]+$/`: a capitalised dictionary-like path segment.
fn is_plain_word(piece: &str) -> bool {
    let mut chars = piece.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic())
        && piece.len() >= 2
        && chars.all(|c| c.is_ascii_lowercase())
}

/// `isGroupedKey`: four or more `-`/`_` groups, each mixing upper, lower and digit characters.
fn is_grouped_key(token: &str) -> bool {
    let groups: Vec<&str> = token.split(['-', '_']).collect();
    groups.len() >= 4
        && groups.iter().all(|group| {
            has_ascii(group, char::is_ascii_uppercase)
                && has_ascii(group, char::is_ascii_lowercase)
                && has_ascii(group, char::is_ascii_digit)
        })
}

fn redact_secret_run(token: &str, grouped: &Regex) -> String {
    if looks_like_secret(token) && !token.split('/').any(is_plain_word) {
        return REDACTED.to_owned();
    }
    grouped
        .replace_all(token, |caps: &regex::Captures<'_>| {
            let piece = &caps[0];
            if looks_like_secret(piece) || is_grouped_key(piece) {
                REDACTED.to_owned()
            } else {
                piece.to_owned()
            }
        })
        .into_owned()
}

/// Truncates to `MAX_ERROR_LENGTH` UTF-16 code units, never splitting a character.
fn truncate_utf16(text: String) -> String {
    let mut units = 0usize;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > MAX_ERROR_LENGTH {
            return text[..index].to_owned();
        }
    }
    text
}

/// `sanitizeDispatchError`: redacts key-shaped tokens and credential pairs from a dispatch error
/// message, then bounds it to 512 UTF-16 code units. Fails only if a built-in pattern is malformed.
pub fn sanitize_dispatch_error(message: &str) -> Result<String, regex::Error> {
    let patterns = patterns().map_err(Clone::clone)?;
    let redacted = patterns.key_token.replace_all(message, REDACTED);
    let redacted = patterns
        .secret_run
        .replace_all(&redacted, |caps: &regex::Captures<'_>| {
            redact_secret_run(&caps[0], &patterns.grouped_run)
        });
    let redacted = patterns.credential_pair.replace_all(&redacted, REDACTED);
    Ok(truncate_utf16(redacted.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_matches_js_failure_table() -> Result<(), String> {
        let org_key = FailureCode::FactoryOrgKeyMissing.metadata();
        assert_eq!(org_key.auto_retry, Some(false));
        assert!(org_key.can_retry);
        assert!(!FailureCode::RunOverdue.metadata().can_retry);
        assert_eq!(FailureCode::ALL.len(), 28);
        for code in FailureCode::ALL {
            assert_eq!(FailureCode::parse(code.as_str()), Some(code));
        }
        assert_eq!(FailureCode::parse("made_up"), None);
        Ok(())
    }

    #[test]
    fn terminal_rules_use_run_incomplete_and_global_limits() {
        assert!(!is_terminal_failure(1, FailureCode::RunFailed));
        assert!(is_terminal_failure(5, FailureCode::RunFailed));
        assert!(!is_terminal_failure(1, FailureCode::RunIncomplete));
        assert!(is_terminal_failure(2, FailureCode::RunIncomplete));
        assert!(is_terminal_failure(1, FailureCode::RunOverdue));
        assert!(is_terminal_failure(1, FailureCode::FactoryOrgKeyMissing));
    }

    #[test]
    fn retry_backoff_doubles_and_caps_at_one_minute() {
        assert_eq!(retry_at_ms(10_000, 0), 11_000);
        assert_eq!(retry_at_ms(10_000, 1), 11_000);
        assert_eq!(retry_at_ms(10_000, 2), 12_000);
        assert_eq!(retry_at_ms(10_000, 4), 18_000);
        assert_eq!(retry_at_ms(0, 50), MAX_BACKOFF_MS);
    }

    #[test]
    fn sanitizer_redacts_keys_and_credential_pairs() -> Result<(), regex::Error> {
        assert_eq!(
            sanitize_dispatch_error("failed with sk-abcdef123 here")?,
            "failed with [redacted] here"
        );
        assert_eq!(
            sanitize_dispatch_error("push ghp_0123456789abcdef rejected")?,
            "push [redacted] rejected"
        );
        assert_eq!(
            sanitize_dispatch_error("auth Bearer abc.def.ghi denied")?,
            "auth [redacted] denied"
        );
        assert_eq!(
            sanitize_dispatch_error("api_key=hunter2 and token: x1")?,
            "[redacted] and [redacted]"
        );
        Ok(())
    }

    #[test]
    fn sanitizer_keeps_paths_and_plain_words() -> Result<(), regex::Error> {
        let path = "repos/Scarlett/ScarlettWorkspaceRootDirectoryName/src";
        assert_eq!(sanitize_dispatch_error(path)?, path);
        Ok(())
    }

    #[test]
    fn sanitizer_redacts_grouped_keys_and_mixed_secrets() -> Result<(), regex::Error> {
        assert_eq!(
            sanitize_dispatch_error("key Ab1xy-Cd2xy-Ef3xy-Gh4xy-Ij5xy gone")?,
            "key [redacted] gone"
        );
        assert_eq!(
            sanitize_dispatch_error("id aB3dE5fG7hJ9kL1mN2pQ4rS6 end")?,
            "id [redacted] end"
        );
        Ok(())
    }

    #[test]
    fn sanitizer_truncates_in_utf16_units_without_splitting_characters() -> Result<(), regex::Error>
    {
        let long = "a".repeat(600);
        assert_eq!(sanitize_dispatch_error(&long)?.len(), MAX_ERROR_LENGTH);
        let astral = "😀".repeat(300);
        let cut = sanitize_dispatch_error(&astral)?;
        assert_eq!(cut.encode_utf16().count(), 512);
        Ok(())
    }
}
