//! Port of Factory's GitHub webhook receiver (`integrations/github/webhook.js`).
//!
//! Pure layers: delivery validation, metadata, classification, verdict parsing, sender
//! authorization, and the per-subscription dispatch plan. Session resolution, signal
//! delivery, subscription storage, and collaborator lookups are adapter responsibilities
//! (see rust/MAP.md).

pub mod classify;
pub mod dispatch;
pub mod identity;
pub mod intake_lookup;
pub mod js;
pub mod metadata;
pub mod permission_cache;
pub mod request;
pub mod rest;
pub mod review_status_comment;
pub mod sender;
pub mod session_footer;
pub mod session_pat_refresh;
pub mod session_subscriptions;
pub mod subscriptions;
pub mod triage_handoff;
pub mod verdict;
