use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Utc};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::{Duration, Instant, sleep_until};

const REQUEST_SPACING: Duration = Duration::from_secs(1);
const FIRST_COOLDOWN_SECS: u64 = 120;
const MAX_COOLDOWN_SECS: u64 = 30 * 60;
const MAX_RETRY_AFTER_SECS: u64 = 365 * 24 * 60 * 60;

static LIMITERS: LazyLock<Mutex<HashMap<String, Arc<Mutex<State>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct State {
    next_request: Instant,
    cooldown_until: Option<Instant>,
    strikes: u32,
}

pub(crate) struct Permit {
    state: OwnedMutexGuard<State>,
}

pub(crate) async fn acquire(host: &str) -> Result<Permit, &'static str> {
    let host = normalize_host(host);
    let state = {
        let mut limiters = LIMITERS.lock().await;
        Arc::clone(limiters.entry(host).or_insert_with(|| {
            Arc::new(Mutex::new(State {
                next_request: Instant::now(),
                cooldown_until: None,
                strikes: 0,
            }))
        }))
    };
    let mut state = state.lock_owned().await;
    let now = Instant::now();
    if state.cooldown_until.is_some_and(|until| until > now) {
        return Err("GitLab host is cooling down");
    }
    state.cooldown_until = None;

    if state.next_request > now {
        sleep_until(state.next_request).await;
    }
    state.next_request = Instant::now() + REQUEST_SPACING;
    Ok(Permit { state })
}

impl Permit {
    pub(crate) fn observe(&mut self, status: u16, retry_after: Option<&str>) {
        let now = Instant::now();
        if (200..300).contains(&status) {
            self.state.strikes = 0;
        } else if status == 429 {
            self.state.strikes = self.state.strikes.saturating_add(1);
            let shift = self.state.strikes.saturating_sub(1).min(10);
            let fallback = FIRST_COOLDOWN_SECS
                .saturating_mul(1u64 << shift)
                .min(MAX_COOLDOWN_SECS);
            let duration = retry_after
                .and_then(retry_after_duration)
                .map(|requested| requested.max(Duration::from_secs(fallback)))
                .unwrap_or_else(|| Duration::from_secs(fallback));
            self.state.cooldown_until = Some(now + duration);
        }
    }
}

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn retry_after_duration(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds.min(MAX_RETRY_AFTER_SECS)));
    }

    let date = DateTime::parse_from_rfc2822(value)
        .ok()?
        .with_timezone(&Utc);
    let remaining = date.signed_duration_since(Utc::now()).to_std().ok()?;
    Some(remaining.min(Duration::from_secs(MAX_RETRY_AFTER_SECS)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}

    #[tokio::test(start_paused = true)]
    async fn spaces_and_serializes_requests() {
        assert_send::<Permit>();
        let first = acquire("spacing.example.").await.unwrap();
        let second = tokio::spawn(acquire("SPACING.EXAMPLE"));
        tokio::task::yield_now().await;
        assert!(!second.is_finished(), "busy permit must block the waiter");

        drop(first);
        tokio::task::yield_now().await;
        assert!(!second.is_finished(), "spacing must block the waiter");
        tokio::time::advance(Duration::from_secs(1)).await;
        let second = second.await.unwrap().unwrap();
        drop(second);

        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(acquire("spacing.example").await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn rate_limit_cools_down_sharedly_and_fails_fast() {
        let mut permit = acquire("cooldown.example").await.unwrap();
        permit.observe(429, None);
        drop(permit);

        assert!(matches!(
            acquire("COOLDOWN.EXAMPLE.").await,
            Err("GitLab host is cooling down")
        ));
        tokio::time::advance(Duration::from_secs(119)).await;
        assert!(acquire("cooldown.example").await.is_err());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(acquire("cooldown.example").await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn simultaneous_waiters_recheck_and_only_one_wins() {
        let first = acquire("waiters.example").await.unwrap();
        let mut waiters = Vec::new();
        for _ in 0..2 {
            waiters.push(tokio::spawn(acquire("WAITERS.EXAMPLE")));
        }
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(waiters.iter().all(|waiter| !waiter.is_finished()));

        drop(first);
        let mut first_waiter = waiters.pop().unwrap();
        let mut second_waiter = waiters.pop().unwrap();
        tokio::select! {
            permit = &mut first_waiter => {
                drop(permit.unwrap().unwrap());
                tokio::time::advance(Duration::from_secs(1)).await;
                drop(second_waiter.await.unwrap().unwrap());
            }
            permit = &mut second_waiter => {
                drop(permit.unwrap().unwrap());
                tokio::time::advance(Duration::from_secs(1)).await;
                drop(first_waiter.await.unwrap().unwrap());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn other_hosts_are_independent() {
        let mut permit = acquire("one.example").await.unwrap();
        permit.observe(429, None);
        drop(permit);

        assert!(acquire("two.example").await.is_ok());
        assert!(acquire("ONE.EXAMPLE").await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn malformed_retry_after_uses_fallback_and_longer_header_wins() {
        let mut permit = acquire("headers.example").await.unwrap();
        permit.observe(429, Some("garbage"));
        drop(permit);
        assert!(acquire("headers.example").await.is_err());

        tokio::time::advance(Duration::from_secs(120)).await;
        let mut permit = acquire("headers.example").await.unwrap();
        permit.observe(429, Some("300"));
        drop(permit);
        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(acquire("headers.example").await.is_err());
        tokio::time::advance(Duration::from_secs(180)).await;
        assert!(acquire("headers.example").await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn success_resets_exponential_cooldown() {
        let mut first = acquire("recovery.example").await.unwrap();
        first.observe(429, None);
        drop(first);
        tokio::time::advance(Duration::from_secs(120)).await;

        let mut second = acquire("recovery.example").await.unwrap();
        second.observe(200, None);
        drop(second);
        tokio::time::advance(Duration::from_secs(1)).await;

        let mut third = acquire("recovery.example").await.unwrap();
        third.observe(429, None);
        drop(third);
        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(
            acquire("recovery.example").await.is_ok(),
            "first strike after success must cool down for 120s, not 240s"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_waiter_leaves_no_permit_behind() {
        let first = acquire("cancel.example").await.unwrap();
        let waiter = tokio::spawn(acquire("cancel.example"));
        tokio::task::yield_now().await;
        waiter.abort();
        drop(first);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(acquire("cancel.example").await.is_ok());
    }

    #[test]
    fn retry_after_parsing_is_overflow_safe() {
        assert_eq!(retry_after_duration("42"), Some(Duration::from_secs(42)));
        assert_eq!(retry_after_duration(" 42 "), Some(Duration::from_secs(42)));
        assert_eq!(retry_after_duration("18446744073709551616"), None);
        assert_eq!(retry_after_duration("garbage"), None);
        assert_eq!(
            retry_after_duration("Wed, 21 Oct 2099 07:28:00 GMT"),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
        assert_eq!(retry_after_duration("Thu, 01 Jan 1970 00:00:00 GMT"), None);
    }
}
