use super::BrowserScope;
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(60);
const CAPACITY: usize = 500;
const PER_AGENT: u8 = 30;

#[derive(Default)]
pub(super) struct Tickets {
    outstanding: HashMap<String, (BrowserScope, Instant)>,
    issued: HashMap<BrowserScope, (Instant, u8)>,
}

impl Tickets {
    pub(super) fn issue(
        &mut self,
        scope: BrowserScope,
        now: Instant,
    ) -> Result<Value, (StatusCode, &'static str)> {
        self.outstanding.retain(|_, (_, until)| *until > now);
        if self.outstanding.len() >= CAPACITY {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "Too many outstanding browser stream upgrade tickets",
            ));
        }
        let mut quota_scope = scope.clone();
        quota_scope.thread_id = None;
        if self.issued.len() >= CAPACITY
            && !self.issued.contains_key(&quota_scope)
            && let Some(oldest) = self
                .issued
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(scope, _)| scope.clone())
        {
            self.issued.remove(&oldest);
        }
        let entry = self.issued.entry(quota_scope).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= PER_AGENT {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "Too many browser stream upgrade tickets requested",
            ));
        }
        let mut random = [0; 32];
        SystemRandom::new().fill(&mut random).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not issue browser ticket",
            )
        })?;
        let ticket = URL_SAFE_NO_PAD.encode(random);
        entry.1 += 1;
        self.outstanding.insert(ticket.clone(), (scope, now + TTL));
        Ok(json!({"ticket":ticket,"expiresIn":TTL.as_secs()}))
    }

    pub(super) fn consume(&mut self, ticket: &str, scope: &BrowserScope, now: Instant) -> bool {
        if self
            .outstanding
            .get(ticket)
            .is_some_and(|(issued, until)| issued == scope && *until > now)
        {
            self.outstanding.remove(ticket);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_scope_expiry_replay_and_quota() {
        let now = Instant::now();
        let mut tickets = Tickets::default();
        let mut scope = BrowserScope {
            agent_id: "a".into(),
            user_id: "local".into(),
            org_id: "one".into(),
            project_id: uuid::Uuid::from_u128(1),
            thread_id: Some("t".into()),
        };
        let issued = tickets.issue(scope.clone(), now).unwrap();
        let key = issued["ticket"].as_str().unwrap();
        let mut foreign = scope.clone();
        foreign.project_id = uuid::Uuid::from_u128(2);
        assert!(!tickets.consume(key, &foreign, now));
        assert!(tickets.consume(key, &scope, now + TTL - Duration::from_millis(1)));
        assert!(!tickets.consume(key, &scope, now + TTL - Duration::from_millis(1)));
        for _ in 1..PER_AGENT {
            tickets.issue(scope.clone(), now).unwrap();
        }
        assert_eq!(
            tickets.issue(scope.clone(), now).unwrap_err().0,
            StatusCode::TOO_MANY_REQUESTS
        );
        scope.agent_id = "b".into();
        let issued = tickets.issue(scope.clone(), now).unwrap();
        assert!(!tickets.consume(issued["ticket"].as_str().unwrap(), &scope, now + TTL));
        scope.agent_id = "a".into();
        assert_eq!(tickets.issue(scope, now + WINDOW).unwrap()["expiresIn"], 30);
    }
}
