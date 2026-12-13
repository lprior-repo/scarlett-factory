#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JiraApiError {
    pub message: String,
    pub status: u16,
    pub code: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JiraError {
    Config(String),
    Api(JiraApiError),
    Transport(String),
    Malformed(String),
}

impl JiraError {
    pub fn message(&self) -> &str {
        match self {
            JiraError::Config(message)
            | JiraError::Transport(message)
            | JiraError::Malformed(message) => message,
            JiraError::Api(api) => &api.message,
        }
    }
}
