use std::fmt;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum LinearError {
    Graphql {
        message: String,
        status: Option<u16>,
        code: Option<String>,
        retry_after_seconds: Option<f64>,
        path: Option<Vec<Value>>,
    },
    InvalidCursor,
    NoData,
    ReauthRequired,
    TokenRequest {
        label: &'static str,
        status: u16,
    },
    TokenNoAccessToken {
        label: &'static str,
    },
    NoConnection {
        org_id: String,
    },
    NotOAuthConnection,
    OutsideSelectedTeams,
    DidNotAcceptComment,
    DidNotAcceptIssueUpdate,
    Transport(String),
    InvalidProjectSourceId,
    InvalidTeamSourceId,
}

impl LinearError {
    pub fn is_reauth(&self) -> bool {
        matches!(self, Self::ReauthRequired)
    }

    pub fn is_rate_limited(&self) -> bool {
        match self {
            Self::Graphql { status, code, .. } => {
                *status == Some(429) || code.as_deref() == Some("RATELIMITED")
            }
            _ => false,
        }
    }

    pub fn is_not_found(&self) -> bool {
        match self {
            Self::Graphql { message, code, .. } => {
                code.as_deref() == Some("ENTITY_NOT_FOUND")
                    || message.to_ascii_lowercase().contains("entity not found")
            }
            _ => false,
        }
    }

    pub fn is_root_not_found(&self, field: &str) -> bool {
        if !self.is_not_found() {
            return false;
        }
        match self {
            Self::Graphql { path, .. } => match path {
                None => true,
                Some(parts) => parts.len() == 1 && parts[0].as_str() == Some(field),
            },
            _ => false,
        }
    }
}

impl fmt::Display for LinearError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Graphql { message, .. } => f.write_str(message),
            Self::InvalidCursor => f.write_str("Linear cursor is invalid or stale."),
            Self::NoData => f.write_str("Linear API returned no data."),
            Self::ReauthRequired => f.write_str(
                "Linear authorization expired. Reconnect Linear to keep syncing intake issues.",
            ),
            Self::TokenRequest { label, status } => {
                write!(f, "Linear {label} failed ({status})")
            }
            Self::TokenNoAccessToken { label } => {
                write!(f, "Linear {label} returned no access token.")
            }
            Self::NoConnection { org_id } => {
                write!(f, "No Linear connection for org {org_id}.")
            }
            Self::NotOAuthConnection => {
                f.write_str("Linear capabilities require an OAuth connection.")
            }
            Self::OutsideSelectedTeams => {
                f.write_str("Linear returned an issue outside the selected teams.")
            }
            Self::DidNotAcceptComment => f.write_str("Linear did not accept the comment."),
            Self::DidNotAcceptIssueUpdate => f.write_str("Linear did not accept the issue update."),
            Self::Transport(detail) => f.write_str(detail),
            Self::InvalidProjectSourceId => f.write_str("Linear project source id is invalid."),
            Self::InvalidTeamSourceId => f.write_str("Linear team source id is invalid."),
        }
    }
}

impl std::error::Error for LinearError {}
