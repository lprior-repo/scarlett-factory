//! Rust port of the Jira adapter in `@mastra/factory` (`integrations/jira/**`).
//!
//! Pure mapping and the Jira HTTP client. The wire is supplied through
//! [`transport::JiraTransport`]; no clock, no environment reads.

pub mod adf;
pub mod agent_tools;
pub mod api;
pub mod binding_scope;
pub mod default_rules;
pub mod error;
pub mod intake;
pub mod integration;
pub mod issue_ingress;
pub mod jql;
pub mod reconciliation_config;
pub mod routes;
pub mod rules_ingest;
pub mod transport;
