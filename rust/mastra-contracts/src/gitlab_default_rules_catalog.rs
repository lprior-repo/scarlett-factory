//! GitLab default rule configuration, without executing rule handlers.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/default-rules.js`
//! (231–252), with canonical event order from
//! `@mastra/factory/dist/_types/@internal_factory-contract@0.0.0/dist/rules/types.d.ts`
//! (37–38). The JS default handlers close over context predicates and decision
//! helpers; this module keeps handler ids and override state as data only.
//!
//! To integrate execution, the consumer must supply the free functions
//! `issueOpened`, `issueClosed`, `materializeMergeRequest`, `mergeRequestUpdated`,
//! `mergeRequestCommented`, `mergeRequestMerged`, and `mergeRequestClosed`, plus
//! the `issueReopened` wrapper (`context.item ? undefined : issueOpened(context)`).
//! Their predicates/helpers are `actorUsername`, `trustedGitLabActor`,
//! `createdAfterFactory`, `authoringCard`, `inPullRequestReview`,
//! `attachedMergeRequest`, `unpickedOutsiderMergeRequest`,
//! `isEventMergeRequest`, `reviewsThisMergeRequest`, `isPullRequestCard`,
//! `isOpenPullRequestSource`, `pullRequestSourceNumber`, `pullRequestSources`,
//! `reviewedPullRequest`, `sourceExternalId`, `trustedPullRequestSource`,
//! `workingPullRequest`, `unreviewedPullRequestCard`, `closedByRoutes`,
//! `pullRequestMoveByRoutes`, and `routedOnly`. This module implements none of
//! those predicates or side-effect-bearing decisions.

use serde_json::Value;

/// Canonical GitLab event order, matching `FACTORY_GITLAB_EVENTS`.
pub const GITLAB_RULE_EVENTS: [&str; 10] = [
    "issueOpened",
    "issueUpdated",
    "issueClosed",
    "issueReopened",
    "issueCommented",
    "mergeRequestOpened",
    "mergeRequestUpdated",
    "mergeRequestCommented",
    "mergeRequestMerged",
    "mergeRequestClosed",
];

/// Default configuration for one event; `handler_id` is an identity, not executable code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLabDefaultRule {
    pub event: &'static str,
    pub handler_id: Option<&'static str>,
    /// Declarative filter identifiers; current defaults express these in handler closures.
    pub filters: &'static [&'static str],
}

/// The default catalog in canonical event order.
pub const DEFAULT_GITLAB_RULES: [GitLabDefaultRule; 10] = [
    GitLabDefaultRule {
        event: "issueOpened",
        handler_id: Some("issueOpened"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "issueUpdated",
        handler_id: None,
        filters: &[],
    },
    GitLabDefaultRule {
        event: "issueClosed",
        handler_id: Some("issueClosed"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "issueReopened",
        handler_id: Some("issueReopened"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "issueCommented",
        handler_id: None,
        filters: &[],
    },
    GitLabDefaultRule {
        event: "mergeRequestOpened",
        handler_id: Some("materializeMergeRequest"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "mergeRequestUpdated",
        handler_id: Some("mergeRequestUpdated"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "mergeRequestCommented",
        handler_id: Some("mergeRequestCommented"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "mergeRequestMerged",
        handler_id: Some("mergeRequestMerged"),
        filters: &[],
    },
    GitLabDefaultRule {
        event: "mergeRequestClosed",
        handler_id: Some("mergeRequestClosed"),
        filters: &[],
    },
];

/// A resolved rule slot, retaining the canonical order and explicit-null overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedGitLabRule<'a> {
    pub event: &'static str,
    pub handler_id: Option<&'a str>,
    pub explicit_override: bool,
    pub filters: &'static [&'static str],
}

/// Configuration error produced while resolving JSON-representable overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLabRuleConfigError {
    pub message: String,
}

impl std::fmt::Display for GitLabRuleConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for GitLabRuleConfigError {}

/// Resolves defaults plus JSON-representable overrides without invoking handlers.
///
/// Omitted fields retain defaults. Explicit `null` disables a handler and records
/// that event as explicitly overridden. Function-valued JS overrides cannot cross
/// the JSON boundary and must be resolved by the integration consumer.
pub fn resolve_gitlab_rules(
    overrides: Option<&Value>,
) -> Result<Vec<ResolvedGitLabRule<'_>>, GitLabRuleConfigError> {
    let Some(overrides) = overrides else {
        return Ok(default_resolved_rules(None));
    };
    let Some(overrides) = overrides.as_object() else {
        return Err(GitLabRuleConfigError {
            message: "GitLab rules must be an object.".to_owned(),
        });
    };
    let invalid_event = overrides
        .keys()
        .find(|event| !GITLAB_RULE_EVENTS.contains(&event.as_str()));
    if let Some(event) = invalid_event {
        return Err(GitLabRuleConfigError {
            message: format!("Unknown GitLab rule event: {event}."),
        });
    }
    let invalid_value = overrides.iter().find(|(_, value)| !value.is_null());
    if let Some((event, _)) = invalid_value {
        return Err(GitLabRuleConfigError {
            message: format!("GitLab rule {event} must be a function, null, or undefined."),
        });
    }
    Ok(default_resolved_rules(Some(overrides)))
}

fn default_resolved_rules(
    overrides: Option<&serde_json::Map<String, Value>>,
) -> Vec<ResolvedGitLabRule<'_>> {
    DEFAULT_GITLAB_RULES
        .iter()
        .map(|rule| {
            let override_value = overrides.and_then(|values| values.get(rule.event));
            ResolvedGitLabRule {
                event: rule.event,
                handler_id: if override_value.is_some() {
                    None
                } else {
                    rule.handler_id
                },
                explicit_override: override_value.is_some(),
                filters: rule.filters,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_GITLAB_RULES, GITLAB_RULE_EVENTS, resolve_gitlab_rules};
    use serde_json::json;

    #[test]
    fn defaults_preserve_canonical_event_order_and_handler_ids()
    -> Result<(), super::GitLabRuleConfigError> {
        let resolved = resolve_gitlab_rules(None)?;
        assert_eq!(
            resolved.iter().map(|rule| rule.event).collect::<Vec<_>>(),
            GITLAB_RULE_EVENTS
        );
        assert_eq!(
            resolved
                .iter()
                .map(|rule| rule.handler_id)
                .collect::<Vec<_>>(),
            DEFAULT_GITLAB_RULES.map(|rule| rule.handler_id)
        );
        assert!(resolved.iter().all(|rule| !rule.explicit_override));
        Ok(())
    }

    #[test]
    fn explicit_null_disables_only_that_handler_without_reordering()
    -> Result<(), super::GitLabRuleConfigError> {
        let overrides = json!({"mergeRequestOpened": null, "issueOpened": null});
        let resolved = resolve_gitlab_rules(Some(&overrides))?;
        assert_eq!(resolved[0].event, "issueOpened");
        assert_eq!(resolved[0].handler_id, None);
        assert!(resolved[0].explicit_override);
        assert_eq!(resolved[5].event, "mergeRequestOpened");
        assert_eq!(resolved[5].handler_id, None);
        assert!(resolved[5].explicit_override);
        assert_eq!(resolved[2].handler_id, Some("issueClosed"));
        assert!(!resolved[2].explicit_override);
        Ok(())
    }

    #[test]
    fn non_object_and_unknown_events_match_configuration_errors() {
        let array = json!([]);
        assert_eq!(
            resolve_gitlab_rules(Some(&array)).map_err(|error| error.message),
            Err("GitLab rules must be an object.".to_owned())
        );
        let unknown = json!({"issueDeleted": null});
        assert_eq!(
            resolve_gitlab_rules(Some(&unknown)).map_err(|error| error.message),
            Err("Unknown GitLab rule event: issueDeleted.".to_owned())
        );
    }

    #[test]
    fn non_null_json_override_is_rejected_instead_of_treated_as_handler() {
        let invalid = json!({"issueOpened": "custom-handler"});
        assert_eq!(
            resolve_gitlab_rules(Some(&invalid)).map_err(|error| error.message),
            Err("GitLab rule issueOpened must be a function, null, or undefined.".to_owned())
        );
    }
}
