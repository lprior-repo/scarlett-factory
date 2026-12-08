//! Error model for the Linear adapter. Each variant carries exactly the data
//! the original JS error carried; `Display` yields the original message text.

use std::fmt;

use serde_json::Value;

/// Every failure the Linear adapter can report.
#[derive(Debug, Clone, PartialEq)]
pub enum LinearError {
    /// A GraphQL `errors` body, or an HTTP failure whose body was parsed.
    /// Mirrors `LinearGraphqlError` (name `LinearGraphqlError`).
    Graphql {
        message: String,
        status: Option<u16>,
        code: Option<String>,
        retry_after_seconds: Option<f64>,
        path: Option<Vec<Value>>,
    },
    /// A pagination cursor that is malformed, foreign to the source set, or repeats.
    InvalidCursor,
    /// A GraphQL response with neither `errors` nor `data`.
    NoData,
    /// The stored OAuth grant can no longer be refreshed; the org must reconnect.
    ReauthRequired,
    /// Linear's token endpoint answered with a non-2xx status.
    TokenRequest { label: &'static str, status: u16 },
    /// Linear's token endpoint answered 2xx without an access token.
    TokenNoAccessToken { label: &'static str },
    /// The org has no Linear connection row.
    NoConnection { org_id: String },
    /// A connection row exists but is not an OAuth connection.
    NotOAuthConnection,
    /// A team-scoped issue came back for a team that was not selected.
    OutsideSelectedTeams,
    /// `commentCreate` returned `success: false` or no comment.
    DidNotAcceptComment,
    /// `issueUpdate` returned `success: false`.
    DidNotAcceptIssueUpdate,
    /// The HTTP client failed before a response arrived, or a 2xx body was not JSON.
    Transport(String),
    /// A platform Linear project source id that does not decode to a workspace and project.
    InvalidProjectSourceId,
    /// A platform Linear team source id that does not decode to a workspace and team.
    InvalidTeamSourceId,
}

impl LinearError {
    /// `true` when the failure means the grant must be re-established.
    pub fn is_reauth(&self) -> bool {
        matches!(self, Self::ReauthRequired)
    }

    /// Linear rate limit: HTTP 429 or the `RATELIMITED` extension code.
    pub fn is_rate_limited(&self) -> bool {
        match self {
            Self::Graphql { status, code, .. } => {
                *status == Some(429) || code.as_deref() == Some("RATELIMITED")
            }
            _ => false,
        }
    }

    /// Linear's "Entity not found" report, by code or message.
    pub fn is_not_found(&self) -> bool {
        match self {
            Self::Graphql { message, code, .. } => {
                code.as_deref() == Some("ENTITY_NOT_FOUND")
                    || message.to_ascii_lowercase().contains("entity not found")
            }
            _ => false,
        }
    }

    /// Whether this is a not-found for the query's root `field`. A not-found
    /// on a nested field means the root exists. An error without a path is
    /// taken to be about the root.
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
