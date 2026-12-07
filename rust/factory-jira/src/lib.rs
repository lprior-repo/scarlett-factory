//! Rust port of the Jira adapter in `@mastra/factory` (`integrations/jira/**`).
//!
//! Pure mapping only: ADF text conversion, intake JQL construction and the
//! binding label slice. No network, no clock, no environment reads.

pub mod adf;
pub mod jql;
