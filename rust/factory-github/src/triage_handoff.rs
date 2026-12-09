use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::sync::Mutex as AsyncMutex;

use crate::{js::js_trim, session_footer::with_session_footer};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TriageKey {
    installation: i64,
    repository: String,
    issue: i64,
}

struct LockEntry {
    lock: Arc<AsyncMutex<()>>,
    active: usize,
}

#[derive(Default)]
pub struct TriageCommentLocks {
    map: Mutex<HashMap<TriageKey, LockEntry>>,
}

impl TriageCommentLocks {
    fn entries(&self) -> MutexGuard<'_, HashMap<TriageKey, LockEntry>> {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn acquire<'a>(&'a self, key: &'a TriageKey) -> KeyLease<'a> {
        let mut entries = self.entries();
        let lock = if let Some(entry) = entries.get_mut(key) {
            entry.active += 1;
            Arc::clone(&entry.lock)
        } else {
            let lock = Arc::new(AsyncMutex::new(()));
            entries.insert(
                key.clone(),
                LockEntry {
                    lock: Arc::clone(&lock),
                    active: 1,
                },
            );
            lock
        };
        KeyLease {
            owner: self,
            key,
            lock,
        }
    }

    async fn serialize<T>(&self, key: TriageKey, operation: impl Future<Output = T>) -> T {
        let lease = self.acquire(&key);
        let guard = lease.lock.lock().await;
        let result = operation.await;
        drop(guard);
        result
    }
}

struct KeyLease<'a> {
    owner: &'a TriageCommentLocks,
    key: &'a TriageKey,
    lock: Arc<AsyncMutex<()>>,
}

impl Drop for KeyLease<'_> {
    fn drop(&mut self) {
        let mut entries = self.owner.entries();
        if let Some(entry) = entries.get_mut(self.key) {
            if entry.active == 1 {
                entries.remove(self.key);
            } else {
                entry.active -= 1;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct OwnRepository {
    pub installation_id: String,
    pub external_id: String,
    pub slug: String,
}

#[derive(Debug, Clone)]
pub struct TriageSessionTarget {
    pub org_id: String,
    pub factory_project_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub own: Option<OwnRepository>,
}

pub trait TriageSessionResolver: Sync {
    fn resolve_session_target(
        &self,
    ) -> impl Future<Output = Result<TriageSessionTarget, String>> + Send + '_;
}

pub trait TriageInstallationLookup: Sync {
    fn installation_external_id<'a>(
        &'a self,
        org_id: &'a str,
        installation_id: &'a str,
    ) -> impl Future<Output = Result<Option<String>, String>> + Send + 'a;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertTriageCommentOutput {
    pub action: String,
    pub comment_id: String,
    pub url: String,
}

pub trait TriageUpsertSink: Sync {
    fn upsert_triage_comment<'a>(
        &'a self,
        installation_id: i64,
        repository: &'a str,
        issue_number: i64,
        body: &'a str,
    ) -> impl Future<Output = Result<UpsertTriageCommentOutput, String>> + Send + 'a;
}

#[derive(Debug)]
pub struct UpsertTriageCommentInput<'a> {
    pub issue_number: i64,
    pub body: &'a str,
    pub public_origin: Option<&'a str>,
}

fn installation_number(raw: &str) -> Option<i64> {
    let value = js_trim(raw);
    let radix = match value.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    let number = match radix {
        Some(radix) => {
            let digits = value.get(2..)?;
            if digits.starts_with(['+', '-']) {
                return None;
            }
            u64::from_str_radix(digits, radix).ok()? as f64
        }
        None => value.parse::<f64>().ok()?,
    };
    (number > 0.0 && number <= 9_007_199_254_740_991.0 && number.fract() == 0.0)
        .then_some(number as i64)
}

fn push_uri_component(url: &mut String, input: &str) {
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            url.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            url.push('%');
            url.push(char::from(HEX[usize::from(byte >> 4)]));
            url.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
    }
}

fn session_url(
    origin: Option<&str>,
    project_id: &str,
    session_id: &str,
    thread_id: &str,
) -> String {
    let Some(origin) = origin
        .map(js_trim)
        .map(|value| value.trim_end_matches('/'))
        .filter(|value| !value.is_empty())
    else {
        return String::new();
    };
    let mut url = String::with_capacity(
        origin.len() + project_id.len() + session_id.len() + thread_id.len() + 32,
    );
    url.push_str(origin);
    url.push_str("/factories/");
    push_uri_component(&mut url, project_id);
    url.push_str("/workspaces/");
    push_uri_component(&mut url, session_id);
    url.push_str("/threads/");
    push_uri_component(&mut url, thread_id);
    url
}

pub async fn upsert_factory_triage_comment(
    locks: &TriageCommentLocks,
    session_resolver: &impl TriageSessionResolver,
    installation_lookup: &impl TriageInstallationLookup,
    sink: &impl TriageUpsertSink,
    input: UpsertTriageCommentInput<'_>,
) -> Result<UpsertTriageCommentOutput, String> {
    let TriageSessionTarget {
        org_id,
        factory_project_id,
        session_id,
        thread_id,
        own,
    } = session_resolver.resolve_session_target().await?;
    let own = own.ok_or_else(|| {
        "The triage handoff needs a session filed under a single repository.".to_owned()
    })?;
    let installation = installation_lookup
        .installation_external_id(&org_id, &own.installation_id)
        .await?
        .ok_or_else(|| "Source-control installation not found for this organization.".to_owned())?;
    let installation = installation_number(&installation)
        .ok_or_else(|| "GitHub installation is invalid.".to_owned())?;
    let key = TriageKey {
        installation,
        repository: own.external_id,
        issue: input.issue_number,
    };
    locks
        .serialize(key, async {
            let url = session_url(
                input.public_origin,
                &factory_project_id,
                &session_id,
                &thread_id,
            );
            let body = with_session_footer(input.body, &url);
            sink.upsert_triage_comment(installation, &own.slug, input.issue_number, &body)
                .await
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        task::{Context, Poll, Waker},
    };

    use super::{TriageCommentLocks, TriageKey};

    fn triage_key() -> TriageKey {
        TriageKey {
            installation: 1,
            repository: "repository".into(),
            issue: 42,
        }
    }

    #[test]
    fn holder_cancellation_unblocks_same_key_waiter_and_reclaims_key() {
        let locks = TriageCommentLocks::default();
        let mut context = Context::from_waker(Waker::noop());
        let mut holder = Box::pin(locks.serialize(triage_key(), pending::<()>()));
        assert!(holder.as_mut().poll(&mut context).is_pending());
        let other_issue = TriageKey {
            issue: 43,
            ..triage_key()
        };
        let mut unrelated = Box::pin(locks.serialize(other_issue, ready(3)));
        assert_eq!(unrelated.as_mut().poll(&mut context), Poll::Ready(3));
        let mut waiter = Box::pin(locks.serialize(triage_key(), ready(7)));
        assert!(waiter.as_mut().poll(&mut context).is_pending());
        drop(holder);
        assert_eq!(waiter.as_mut().poll(&mut context), Poll::Ready(7));
        assert!(locks.entries().is_empty());
    }

    #[test]
    fn waiter_cancellation_keeps_holder_and_reclaims_key_on_release() {
        let locks = TriageCommentLocks::default();
        let mut context = Context::from_waker(Waker::noop());
        let mut holder = Box::pin(locks.serialize(triage_key(), pending::<()>()));
        assert!(holder.as_mut().poll(&mut context).is_pending());
        let mut cancelled = Box::pin(locks.serialize(triage_key(), ready(1)));
        assert!(cancelled.as_mut().poll(&mut context).is_pending());
        drop(cancelled);
        let mut next = Box::pin(locks.serialize(triage_key(), ready(2)));
        assert!(next.as_mut().poll(&mut context).is_pending());
        drop(holder);
        assert_eq!(next.as_mut().poll(&mut context), Poll::Ready(2));
        assert!(locks.entries().is_empty());
    }
}
