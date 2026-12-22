use scarlett_core::contracts::factory_dispatch_policy::{IDLE_RECHECK_MS, POLL_MS};

pub(super) fn schedule_delay_ms(
    idle_delay: Option<Result<i64, sqlx::Error>>,
) -> (i64, Option<sqlx::Error>) {
    match idle_delay {
        Some(Ok(delay_ms)) => (delay_ms.clamp(POLL_MS, IDLE_RECHECK_MS), None),
        Some(Err(error)) => (POLL_MS, Some(error)),
        None => (POLL_MS, None),
    }
}

#[cfg(test)]
mod tests {
    use super::schedule_delay_ms;
    use scarlett_core::contracts::factory_dispatch_policy::{IDLE_RECHECK_MS, POLL_MS};

    #[test]
    fn idle_delay_query_failure_retries_at_the_poll_interval() {
        let (delay_ms, error) = schedule_delay_ms(Some(Err(sqlx::Error::PoolClosed)));

        assert_eq!(delay_ms, POLL_MS);
        assert!(error.is_some());
    }

    #[test]
    fn successful_idle_delay_remains_bounded() {
        assert_eq!(schedule_delay_ms(Some(Ok(0))).0, POLL_MS);
        assert_eq!(
            schedule_delay_ms(Some(Ok(IDLE_RECHECK_MS + 1))).0,
            IDLE_RECHECK_MS
        );
        assert_eq!(schedule_delay_ms(Some(Ok(2 * POLL_MS))).0, 2 * POLL_MS);
    }
}
