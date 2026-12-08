//! Native ports of the provider-integration helpers shared by the GitHub,
//! GitLab, Slack and Linear webhook paths in `@mastra/factory`.
//!
//! Each module ports one installed source file under
//! `integrations/`; see `rust/MAP.md` for what is not ported and why.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

pub mod channel_announcements;
pub mod member_access;
pub mod notification_sender;
pub mod pull_request_contract;
pub mod pull_request_head;
pub mod session_resolve;
pub mod subscription_session;

/// A failure reported by a storage, session, tenant or provider dependency.
/// The JS code propagates these as rejected promises; the port keeps the
/// message and lets the caller decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure(pub String);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

/// A dyn-compatible future resolving to a `Failure`-carrying result. The provider
/// and storage seams return these so the trait objects stay `Arc<dyn …>`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Failure>> + Send + 'a>>;
