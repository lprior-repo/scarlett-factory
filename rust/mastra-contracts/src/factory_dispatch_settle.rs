//! What `#dispatchDecision` writes back for one attempt that did not complete: the settlement of
//! a superseded, postponed or failed attempt, with its backoff, terminal flag, delivery-generation
//! advance and sanitized error text. The store writes themselves live in `mastra-pg`.

use crate::factory_dispatch_errors::{FailureCode, retry_at_ms, sanitize_dispatch_error};
use crate::factory_dispatch_policy::{
    Settlement, advances_delivery_generation, failure_is_terminal, postpone_until_ms,
};

/// Why an attempt did not complete, as raised by the dispatcher's collaborators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptError {
    /// The card moved on before the decision could act.
    Superseded,
    /// The decision could not act yet and did nothing.
    Postponed { available_at_ms: Option<i64> },
    /// A dispatch failure. `rule_rejected_settled` is a board rule rejection that settled the
    /// decision already, which is terminal regardless of attempts.
    Failed {
        code: FailureCode,
        rule_rejected_settled: bool,
        message: String,
    },
}

impl AttemptError {
    /// An error that is not a typed dispatch failure: it maps to `FailureCode::Unknown`.
    pub fn plain(message: impl Into<String>) -> Self {
        Self::Failed {
            code: FailureCode::Unknown,
            rule_rejected_settled: false,
            message: message.into(),
        }
    }
}

/// A failed attempt as written to the decision row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub terminal: bool,
    pub advance_delivery_generation: bool,
    pub available_at_ms: i64,
    pub code: FailureCode,
    pub last_error: String,
}

/// The write an attempt settles to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settled {
    Superseded,
    Postponed { available_at_ms: i64 },
    Failed(Failure),
}

/// Settles an attempt that ended in `error` after `attempts` claims, with `executed` telling
/// whether the effect had already run. `cycle_now_ms` anchors backoff and postponement.
pub fn settle_attempt(
    error: AttemptError,
    attempts: i64,
    cycle_now_ms: i64,
    executed: bool,
) -> Result<Settled, regex::Error> {
    match error {
        AttemptError::Superseded => Ok(Settled::Superseded),
        AttemptError::Postponed { available_at_ms } => Ok(Settled::Postponed {
            available_at_ms: postpone_until_ms(cycle_now_ms, available_at_ms),
        }),
        AttemptError::Failed {
            code,
            rule_rejected_settled,
            message,
        } => {
            let terminal = failure_is_terminal(code, rule_rejected_settled, attempts);
            let settlement = Settlement::Failed { terminal };
            Ok(Settled::Failed(Failure {
                terminal,
                advance_delivery_generation: advances_delivery_generation(settlement, executed),
                available_at_ms: retry_at_ms(cycle_now_ms, attempts),
                code,
                last_error: sanitize_dispatch_error(&message)?,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_644_800_000;
    const MESSAGE: &str = "gh 502: upstream unavailable";

    fn failure(terminal: bool, advance: bool, available_at_ms: i64) -> Settled {
        Settled::Failed(Failure {
            terminal,
            advance_delivery_generation: advance,
            available_at_ms,
            code: FailureCode::Unknown,
            last_error: MESSAGE.to_owned(),
        })
    }

    fn plain(attempts: i64, executed: bool) -> Result<Settled, regex::Error> {
        settle_attempt(AttemptError::plain(MESSAGE), attempts, NOW, executed)
    }

    #[test]
    fn first_retryable_failure_backs_off_one_second_and_advances() {
        assert_eq!(plain(1, false), Ok(failure(false, true, NOW + 1_000)));
    }

    #[test]
    fn fifth_attempt_is_terminal_and_backs_off_sixteen_seconds() {
        assert_eq!(plain(5, false), Ok(failure(true, true, NOW + 16_000)));
    }

    #[test]
    fn completed_execution_keeps_the_delivery_generation() {
        assert_eq!(plain(1, true), Ok(failure(false, false, NOW + 1_000)));
    }

    #[test]
    fn rule_rejection_is_terminal_on_the_first_attempt() {
        let error = AttemptError::Failed {
            code: FailureCode::Unknown,
            rule_rejected_settled: true,
            message: MESSAGE.to_owned(),
        };
        assert_eq!(
            settle_attempt(error, 1, NOW, false),
            Ok(failure(true, true, NOW + 1_000))
        );
    }

    #[test]
    fn postpone_without_request_waits_ten_seconds() {
        let settled = settle_attempt(
            AttemptError::Postponed {
                available_at_ms: None,
            },
            1,
            NOW,
            false,
        );
        assert_eq!(
            settled,
            Ok(Settled::Postponed {
                available_at_ms: NOW + 10_000
            })
        );
    }

    #[test]
    fn superseded_attempt_settles_without_error_text() {
        assert_eq!(
            settle_attempt(AttemptError::Superseded, 1, NOW, false),
            Ok(Settled::Superseded)
        );
    }
}
