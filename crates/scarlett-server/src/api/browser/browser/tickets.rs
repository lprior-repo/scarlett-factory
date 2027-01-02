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
    outstanding: HashMap<String, (BrowserScope, Option<uuid::Uuid>, Instant)>,
    issued: HashMap<BrowserScope, (Instant, u8)>,
}

impl Tickets {
    pub(super) fn issue(
        &mut self,
        scope: BrowserScope,
        credential_id: Option<uuid::Uuid>,
        now: Instant,
    ) -> Result<Value, (StatusCode, &'static str)> {
        self.outstanding.retain(|_, (_, _, until)| *until > now);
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
        self.outstanding.insert(ticket.clone(), (scope, credential_id, now + TTL));
        Ok(json!({"ticket":ticket,"expiresIn":TTL.as_secs()}))
    }

    pub(super) fn lookup(
        &self,
        ticket: &str,
        agent: &str,
        thread: Option<&str>,
        shared: bool,
        now: Instant,
    ) -> Option<(BrowserScope, Option<uuid::Uuid>)> {
        let (scope, credential_id, until) = self.outstanding.get(ticket)?;
        (*until > now && scope.agent_id == agent && (shared || scope.thread_id.as_deref() == thread))
            .then(|| (scope.clone(), *credential_id))
    }

    pub(super) fn consume(&mut self, ticket: &str, now: Instant) -> bool {
        self.outstanding.remove(ticket).is_some_and(|(_, _, until)| until > now)
    }

    #[cfg(test)]
    pub(super) fn expire(&mut self, ticket: &str) {
        if let Some((_, _, until)) = self.outstanding.get_mut(ticket) {
            *until = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_scope_expiry_replay_and_quota() -> Result<(), &'static str> {
        let now = Instant::now();
        let mut tickets = Tickets::default();
        let mut scope = BrowserScope {
            agent_id: "a".into(),
            user_id: "local".into(),
            org_id: "one".into(),
            project_id: uuid::Uuid::from_u128(1),
            thread_id: Some("t".into()),
        };
        let issued = tickets.issue(scope.clone(), None, now).map_err(|(_, message)| message)?;
        let key = issued["ticket"].as_str().ok_or("missing ticket")?;
        let before_expiry = now + TTL - Duration::from_millis(1);
        assert!(tickets.lookup(key, "b", Some("t"), false, now).is_none());
        assert!(tickets.lookup(key, "a", Some("other"), false, now).is_none());
        assert_eq!(tickets.lookup(key, "a", Some("t"), false, before_expiry), Some((scope.clone(), None)));
        assert!(tickets.consume(key, before_expiry));
        assert!(!tickets.consume(key, before_expiry));
        for _ in 1..PER_AGENT {
            tickets.issue(scope.clone(), None, now).map_err(|(_, message)| message)?;
        }
        assert_eq!(
            tickets.issue(scope.clone(), None, now).unwrap_err().0,
            StatusCode::TOO_MANY_REQUESTS
        );
        scope.agent_id = "b".into();
        let issued = tickets.issue(scope.clone(), None, now).map_err(|(_, message)| message)?;
        let key = issued["ticket"].as_str().ok_or("missing ticket")?;
        assert!(tickets.lookup(key, "b", Some("t"), false, now + TTL).is_none());
        scope.agent_id = "a".into();
        let issued = tickets.issue(scope, None, now + WINDOW).map_err(|(_, message)| message)?;
        assert_eq!(issued["expiresIn"], 30);
        Ok(())
    }
}
