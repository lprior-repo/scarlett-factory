use std::fmt::{Display, Formatter};

use crate::contracts::provider_error::provider_error_status_code;
pub use crate::contracts::provider_error::{
    ProviderFailureKind, cause_of, classify_provider_error, is_provider_call_error,
};
use serde_json::Value;

pub const FACTORY_ERROR_NAMES: &[&str] = &[
    "BoardDefinitionError",
    "BoardWriteError",
    "FactoryProjectNotFoundError",
    "FactoryRuleValidationError",
    "FactoryRunBindingSupersededError",
    "FactorySecretDecryptionError",
    "FactorySourceControlConflictError",
    "FactorySourceSessionResolutionError",
    "FactoryStartTransitionError",
    "GitLabApiError",
    "IncidentioApiError",
    "LinearGraphqlError",
    "LinearReauthRequiredError",
    "ScarlettGatewayError",
    "MaterializeError",
    "PlatformConnectionNotConnectedError",
    "PullRequestClosedError",
    "RealtimeSessionError",
    "ReviewBoardInUseError",
    "SessionBranchHeldError",
    "SessionOwnershipMismatchError",
    "SetupCommandError",
    "SkillInvocationError",
    "SlackSessionStartError",
    "SourceControlConnectionNotFoundError",
    "StoredBoardError",
    "UntrustedSharedSessionError",
    "WorkItemRelationError",
    "WorkItemRepositoryError",
    "WorkItemSourceConflictError",
    "WorkItemSplitModeError",
    "WorkItemUpdateConflictError",
];

const BUILT_IN_ERROR_NAMES: &[&str] = &[
    "AbortError",
    "EvalError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "TimeoutError",
    "TypeError",
    "URIError",
];
const MAX_CAUSE_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownFailureCode(String);

impl Display for UnknownFailureCode {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "unknown factory dispatch failure code: {}",
            self.0
        )
    }
}

impl std::error::Error for UnknownFailureCode {}

pub fn public_failure_reason(
    code: Option<&str>,
    error: &Value,
) -> Result<String, UnknownFailureCode> {
    let label = match failure_label(code) {
        Some(label) => label,
        None => {
            return Err(UnknownFailureCode(
                code.map_or_else(String::new, str::to_owned),
            ));
        }
    };
    let detail = public_detail(error);
    Ok(match detail {
        Some(detail) => format!("{label} ({detail})"),
        None => label.to_owned(),
    })
}

fn failure_label(code: Option<&str>) -> Option<&'static str> {
    match code {
        None | Some("unknown") => Some("Factory automation failed"),
        Some("session_unavailable") => Some("Factory session unavailable"),
        Some("source_control_missing") => Some("Source-control connection unavailable"),
        Some("source_repository_missing") => Some("Source repository unavailable"),
        Some("source_repository_ambiguous") => Some("Work item repository unresolved"),
        Some("unsupported_provider_item") => Some("Unsupported provider work item"),
        Some("notification_delivery_failed") => Some("Factory message delivery failed"),
        Some("run_terminal_event_missing") => Some("Agent run terminal event was not observed"),
        Some("run_incomplete") => Some("Agent run ended before completing the working phase"),
        Some("skill_delivery_ambiguous") => Some("Factory skill delivery could not be confirmed"),
        Some("run_overdue") => Some("Agent run is overdue"),
        Some("plan_approval_limit") => {
            Some("Agent kept resubmitting its plan past the approval limit")
        }
        Some("repository_git_missing") => Some("Git is unavailable in the workspace"),
        Some("repository_sandbox_unresponsive") => Some("Workspace sandbox stopped responding"),
        Some("repository_egress_blocked") => Some("Repository network access is blocked"),
        Some("repository_clone_failed") => Some("Repository clone failed"),
        Some("repository_pull_failed") => Some("Repository update failed"),
        Some("repository_push_failed") => Some("Repository push failed"),
        Some("repository_commit_failed") => Some("Repository commit failed"),
        Some("repository_cli_missing") => Some("GitHub CLI is unavailable in the workspace"),
        Some("repository_pr_failed") => Some("Pull request creation failed"),
        Some("run_configuration_invalid") => Some("Run configuration rejected by provider"),
        Some("run_credentials_unavailable") => Some("Model credentials unavailable for the run"),
        Some("run_user_unauthenticated") => Some("Run started without an authenticated user"),
        Some("factory_org_key_missing") => {
            Some("Add an organization model key to run this automatically")
        }
        Some("run_failed") => Some("Agent run ended in error"),
        Some("run_allowance_spent") => Some("Agent used up its model allowance before finishing"),
        Some("plan_awaiting_approval") => Some("Plan waiting for review"),
        Some("run_awaiting_input") => Some("Agent is waiting for an answer"),
        Some(_) => None,
    }
}

fn public_detail(error: &Value) -> Option<String> {
    let chain = std::iter::successors(Some(error), |current: &&Value| cause_of(current))
        .take(MAX_CAUSE_DEPTH)
        .take_while(|candidate| candidate.is_object())
        .collect::<Vec<_>>();
    let where_name = chain
        .iter()
        .find_map(|candidate| names_of(candidate).find(|name| FACTORY_ERROR_NAMES.contains(name)));
    let what = chain
        .iter()
        .find_map(|candidate| provider_detail(candidate))
        .or_else(|| {
            chain
                .iter()
                .find_map(|candidate| rule_rejection_detail(candidate))
        })
        .or_else(|| {
            chain.iter().find_map(|candidate| {
                names_of(candidate)
                    .find(|name| BUILT_IN_ERROR_NAMES.contains(name))
                    .map(str::to_owned)
            })
        });
    match (where_name, what) {
        (Some(where_name), Some(what)) => Some(format!("{where_name}: {what}")),
        (Some(where_name), None) => Some(where_name.to_owned()),
        (None, what) => what,
    }
}

fn names_of(error: &Value) -> impl Iterator<Item = &str> {
    [
        error.get("name").and_then(Value::as_str),
        error
            .get("constructor")
            .and_then(|constructor| constructor.get("name"))
            .and_then(Value::as_str)
            .or_else(|| error.get("constructorName").and_then(Value::as_str))
            .map(strip_constructor_suffix),
    ]
    .into_iter()
    .flatten()
}

fn strip_constructor_suffix(name: &str) -> &str {
    name.rsplit_once('$')
        .filter(|(_, suffix)| {
            !suffix.is_empty() && suffix.chars().all(|character| character.is_ascii_digit())
        })
        .map_or(name, |(base, _)| base)
}

fn provider_detail(error: &Value) -> Option<String> {
    if !is_provider_call_error(error) {
        return None;
    }
    let detail = classify_provider_error(error).public_detail()?;
    let status = provider_error_status_code(error);
    Some(
        match status.filter(|status| (400.0..600.0).contains(status)) {
            Some(status) => format!("{detail}, HTTP {status}"),
            None => detail.to_owned(),
        },
    )
}

fn rule_rejection_detail(error: &Value) -> Option<String> {
    if error.get("$class").and_then(Value::as_str) != Some("FactoryRuleRejectedError") {
        return None;
    }
    match error.get("code").and_then(Value::as_str) {
        Some("forbidden") => Some("the board refused the move".to_owned()),
        Some("invalid_transition") => Some("the board does not allow that move".to_owned()),
        Some("missing_binding") => Some("the card has no run binding for that move".to_owned()),
        Some("stale") => Some("the card changed while it was being moved".to_owned()),
        Some("timeout") => Some("a board rule timed out".to_owned()),
        Some("rule_error") => Some("a board rule threw an error".to_owned()),
        Some("causal_depth_exceeded") => {
            Some("too many automatic moves chained from one change".to_owned())
        }
        Some("repeated_transition") => {
            Some("the same automatic move repeated too often".to_owned())
        }
        Some("approval_required") => Some("the move needs approval from a person".to_owned()),
        Some("card_busy") => Some("a run is already in flight on the card".to_owned()),
        _ => None,
    }
}
