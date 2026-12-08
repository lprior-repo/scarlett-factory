//! Port of Factory's GitHub webhook receiver (`integrations/github/webhook.js`).
//!
//! Pure layers: delivery validation, metadata, classification, verdict parsing, sender
//! authorization, and the per-subscription dispatch plan. Session resolution, signal
//! delivery, subscription storage, and collaborator lookups are adapter responsibilities
//! (see rust/MAP.md).

pub mod classify;
pub mod dispatch;
pub mod github_rest;
pub mod identity;
pub mod js;
pub mod metadata;
pub mod permission_cache;
pub mod request;
pub mod reconcile_events;
pub mod rules_ingest;
pub mod rest;
pub mod sender;
pub mod verdict;
