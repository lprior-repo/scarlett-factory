//! Reconnect policy for the session stream, as the Mastra client applies it
//! (`@mastra/client-js` session `subscribe`): a dropped response is
//! re-requested after a fixed delay, without limit, and the re-request stops
//! for any terminal HTTP status. Reconnect is live-only: the new response
//! carries no earlier events, and the client refreshes its state snapshot
//! instead (`onReconnect`).

use std::time::Duration;

/// `delayMs` the client's `reconnect: true` option resolves to.
pub const RECONNECT_DELAY: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Retry,
    Stop,
}

/// Whether a failed re-request should be retried. Terminal statuses are
/// 4xx and 501, except 408 (timeout) and 429 (rate limit), which retry.
pub fn decide(status: u16) -> Decision {
    let terminal = (400..500).contains(&status) || status == 501;
    if terminal && status != 408 && status != 429 {
        Decision::Stop
    } else {
        Decision::Retry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_statuses_stop_and_transient_ones_retry() {
        assert_eq!(decide(404), Decision::Stop);
        assert_eq!(decide(401), Decision::Stop);
        assert_eq!(decide(501), Decision::Stop);
        assert_eq!(decide(408), Decision::Retry);
        assert_eq!(decide(429), Decision::Retry);
        assert_eq!(decide(503), Decision::Retry);
    }
}
