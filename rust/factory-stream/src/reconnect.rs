use std::time::Duration;

pub const RECONNECT_DELAY: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Retry,
    Stop,
}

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
