//! Rust port of the Jira adapter in `@mastra/factory` (`integrations/jira/**`).
//!
//! Pure mapping and the Jira HTTP client. The wire is supplied through
//! [`transport::JiraTransport`]; no clock, no environment reads.

pub mod adf;
pub mod api;
pub mod binding_scope;
pub mod error;
pub mod intake;
pub mod jql;
pub mod transport;
