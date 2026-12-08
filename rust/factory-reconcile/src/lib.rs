//! Pure logic of the integration reconciliation workers (`@mastra/factory` `dist/integrations/`
//! `issue-reconcile-worker.js`, `issue-reconciler.js`, `intake-discovery.js`, `kept-cards.js`,
//! `reconciliation-config.js`, `startup-summary.js`, and `dist/linked-repositories-changed.js`).
//!
//! Storage, provider HTTP, intake, pubsub, leases, and clocks sit behind traits defined beside
//! each port. See `rust/MAP.md` § factory-reconcile for what is and is not ported.

pub mod card;
pub mod config;
pub mod connect_events;
pub mod github_acceptance_labels;
pub mod github_event_worker;
pub mod github_issue_intake;
pub mod github_stale_reviews;
pub mod github_token_refresh;
pub mod intake_discovery;
pub mod issue_reconcile_worker;
pub mod issue_reconciler;
pub mod kept_cards;
pub mod linked_repositories_changed;
pub mod platform_connect;
pub mod platform_error;
pub mod pull_request_source;
pub mod settle_or_abort;
pub mod slack_thread;
pub mod summary;
pub mod time;
