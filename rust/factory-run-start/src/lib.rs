//! Harness session run-start seam for Factory's pending-start dispatcher
//! (`@mastra/factory` dist `rules/dispatcher.js:2566-2656`, `watchRun` 127-256).

pub mod credential_snapshot;
pub mod kickoff;
pub mod pending_start;
pub mod request_context;
pub mod run_watch;
pub mod session;

#[cfg(test)]
mod tests;

use mastra_contracts::factory_dispatch_errors::FailureCode;

/// A failure of the run-start leg, as `#dispatchPendingStart` records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// `FactoryDispatchError(code, message)`. `ended_in_error` marks `RunEndedInError`.
    Failed {
        code: FailureCode,
        message: String,
        ended_in_error: bool,
    },
    /// A plain `Error` with no failure code.
    Unknown(String),
    /// `FactoryRunStopped`: a client stopped the run; it settles without retry.
    Stopped,
}

impl StartError {
    pub fn failed(code: FailureCode, message: impl Into<String>) -> Self {
        Self::Failed {
            code,
            message: message.into(),
            ended_in_error: false,
        }
    }

    pub fn unknown(message: impl Into<String>) -> Self {
        Self::Unknown(message.into())
    }
}
