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

impl JiraError {
    /// The JS `err.message` of the failure.
    pub fn message(&self) -> &str {
        match self {
            JiraError::Config(message)
            | JiraError::Transport(message)
            | JiraError::Malformed(message) => message,
            JiraError::Api(api) => &api.message,
        }
    }
}
