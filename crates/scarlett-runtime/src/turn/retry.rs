pub fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_only_timeouts_conflicts_rate_limits_and_server_errors() {
        for status in [408, 409, 429, 500, 503] {
            assert!(is_retryable(status), "{status}");
        }
        for status in [200, 400, 401, 404] {
            assert!(!is_retryable(status), "{status}");
        }
    }
}
