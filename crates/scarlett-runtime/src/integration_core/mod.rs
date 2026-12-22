use std::fmt;

pub mod channel_announcements;
pub mod member_access;
pub mod pull_request_contract;
pub mod pull_request_head;
pub mod session_resolve;
pub mod subscription_session;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure(pub String);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}
