//! Vocabularies and limits from `@mastra/factory`'s `rules/validation.js` and the factory contract.

pub(super) const MAX_CAUSAL_DEPTH: u32 = 8;
pub(super) const MAX_JSON_DEPTH: u32 = 8;
pub(super) const MAX_JSON_COLLECTION_SIZE: usize = 100;
pub(super) const MAX_METADATA_JSON_LENGTH: usize = 16384;
pub(super) const MAX_CHANGED_NAMES: usize = 100;
pub(super) const MAX_CHANGED_NAME_LENGTH: usize = 500;
pub(super) const MAX_GOAL_RUNS: f64 = 50.0;
/// `Number.MAX_SAFE_INTEGER`.
pub(super) const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub(super) const STATUS_EVENTS: &[&str] = &[
    "work_item.opened",
    "work_item.reopened",
    "work_item.updated",
    "work_item.closed",
    "pull_request.opened",
    "pull_request.reopened",
    "pull_request.updated",
    "pull_request.synchronized",
    "pull_request.review_requested",
    "pull_request.merged",
    "pull_request.closed",
];
pub(super) const UPDATE_EVENTS: &[&str] = &["work_item.updated", "pull_request.updated"];
pub(super) const ACTIVITY_EVENTS: &[&str] = &["work_item.commented", "work_item.edited"];
pub(super) const CLOSE_REASONS: &[&str] = &["completed", "canceled"];
pub(super) const REJECTION_CODES: &[&str] = &[
    "forbidden",
    "invalid_transition",
    "missing_binding",
    "stale",
    "timeout",
    "rule_error",
    "causal_depth_exceeded",
    "repeated_transition",
];
pub(super) const WORK_ITEM_SOURCES: &[&str] = &[
    "github-issue",
    "github-pr",
    "gitlab-issue",
    "gitlab-pr",
    "linear-issue",
    "jira-issue",
    "incidentio-follow-up",
    "github-dependabot-alert",
    "vanta-vulnerability",
    "detail-finding",
    "manual",
];
