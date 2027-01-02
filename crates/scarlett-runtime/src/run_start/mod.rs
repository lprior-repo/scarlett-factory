pub mod checkout;
pub mod credential_snapshot;
pub mod kickoff;
pub mod lineage;
pub mod pending_start;
pub mod run_watch;
pub mod session;

#[cfg(test)]
mod tests;

use scarlett_core::contracts::factory_dispatch_errors::FailureCode;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("{message}")]
    Failed {
        code: FailureCode,
        message: String,
        ended_in_error: bool,
    },
    #[error("{0}")]
    Unknown(String),
    #[error("run start was stopped")]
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
