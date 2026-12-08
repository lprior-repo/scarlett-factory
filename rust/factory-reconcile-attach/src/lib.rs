//! Port of `attachJiraIssueReconciler` (`integrations/jira/issue-reconciler.js`): the Jira wiring of
//! the issue reconciler and intake discovery. The sweeps live in `factory-reconcile`; this crate
//! holds the Jira decisions (`ingress`, `policy`, `sources`) and composes them (`attach`).
//! Host-owned domains (Jira rules, boards, storage, Jira client) sit behind the traits in `host`.

pub mod attach;
pub mod host;
pub mod ingress;
pub mod policy;
pub mod resume;
pub mod sources;
pub mod terminal;
