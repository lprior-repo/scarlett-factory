//! Error values for the Jira adapter (`JiraApiError` and client config errors).

/// Normalized Jira API failure carrying the HTTP status and Jira's error detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JiraApiError {
    pub message: String,
    pub status: u16,
    pub code: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JiraError {
    /// Client construction refused (JS plain `Error`).
    Config(String),
    /// Jira answered with a non-2xx status (JS `JiraApiError`).
    Api(JiraApiError),
    /// The transport failed before a response was read.
    Transport(String),
    /// A 2xx body was not valid JSON where JSON was expected.
    Malformed(String),
}
