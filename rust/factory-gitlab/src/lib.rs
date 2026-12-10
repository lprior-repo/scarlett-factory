//! Port of the GitLab integration adapter from `@mastra/factory`.
//!
//! Pinned source: `dist/integrations/gitlab/*.js`. See `rust/MAP.md`.

pub mod api;
pub mod connect_events;
pub mod discovery;
pub mod event_rules;
pub mod event_rules_storage;
pub mod gitlab_rules;
pub mod intake_lookup;
pub mod reconciliation_config;
pub mod routed_sources;
pub mod session_subscriptions;
pub mod subscriptions;
pub mod version_control;
pub mod webhook;
pub mod webhook_classify;
pub mod webhook_dispatch;
pub mod webhook_signal;
