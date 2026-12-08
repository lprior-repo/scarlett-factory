//! The composed `SessionSignalPort`: PG persistence, the session registry, the live-run
//! registry, the turn runner, and the per-thread signal queues of active runs.
//!
//! A notification is persisted before it is reported accepted. A signal offered to an active
//! run is `Delivered` only once it sits in that run's queue; a signal still queued when the run
//! ends is delivered by a follow-up turn on the same thread, so no accepted signal is dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use factory_integration_core::Failure;
use factory_integration_core::notification_sender::{
    Acceptance, NotificationInput, NotificationTarget,
};
use factory_live_sessions::live_runs::LiveRunRegistry;
use factory_turn::FactoryError;
use factory_turn::signal_queue::{Enqueue, QueuedSignal, SignalQueue};
use factory_turn::state_signal::{StateSignal, signal_to_xml};
use mastra_harness::messages::UserTurn;
use mastra_pg::notifications::{self, NewNotification};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::notification::SessionSignalPort;
use super::send_message::{TurnRunner, send_message};
use super::{LiveSession, SessionRegistry, StartupPrompt};

/// Pending signals one active run holds before further offers are deferred.
pub const SIGNAL_CAPACITY: usize = 32;
/// How long a deferred signal waits before its delivery is retried.
const DEFER_MS: u64 = 1_000;

/// The open signal queue of each thread with an active run.
#[derive(Default)]
pub struct ThreadSignals {
    queues: Mutex<HashMap<String, Arc<SignalQueue>>>,
}

impl ThreadSignals {
    /// Opens a queue for a run starting on `thread`, replacing none: a thread has one open run.
    pub fn open(&self, thread: &str) -> Arc<SignalQueue> {
        let queue = Arc::new(SignalQueue::new(SIGNAL_CAPACITY));
        self.lock().insert(thread.to_owned(), Arc::clone(&queue));
        queue
    }

    /// Unregisters `queue` for `thread` and closes it. The signals it still held are returned.
    pub fn close(&self, thread: &str, queue: &Arc<SignalQueue>) -> Vec<QueuedSignal> {
        {
            let mut queues = self.lock();
            if queues
                .get(thread)
                .is_some_and(|open| Arc::ptr_eq(open, queue))
            {
                queues.remove(thread);
            }
        }
        queue.close()
    }

    /// Offers `signal` to the open queue of `thread`, or `None` when no run is open there.
    pub fn push(&self, thread: &str, signal: QueuedSignal) -> Option<Enqueue> {
        let queue = self.lock().get(thread).cloned()?;
        Some(queue.push(signal))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<SignalQueue>>> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The prompt of a turn carrying `signals` that no active run took: their XML, in order.
pub fn leftover_prompt(signals: &[QueuedSignal]) -> Result<UserTurn, FactoryError> {
    let mut text = Vec::with_capacity(signals.len());
    for item in signals {
        text.push(signal_to_xml(&item.signal)?);
    }
    Ok(UserTurn::text(text.join("\n")))
}

/// Composes the notification port over the live session runtime.
pub struct SessionSignalAdapter<R> {
    pool: PgPool,
    sessions: Arc<SessionRegistry>,
    runs: Arc<LiveRunRegistry>,
    runner: R,
    startup: StartupPrompt,
    signals: Arc<ThreadSignals>,
}

impl<R: TurnRunner> SessionSignalAdapter<R> {
    pub fn new(
        pool: PgPool,
        sessions: Arc<SessionRegistry>,
        runs: Arc<LiveRunRegistry>,
        runner: R,
        startup: StartupPrompt,
        signals: Arc<ThreadSignals>,
    ) -> Self {
        Self {
            pool,
            sessions,
            runs,
            runner,
            startup,
            signals,
        }
    }

    fn session_on(
        &self,
        target: &NotificationTarget<'_>,
    ) -> Result<Arc<LiveSession>, Failure> {
        let session = self
            .sessions
            .get_session(target.session_id)
            .ok_or_else(|| Failure(format!("session {} is not live", target.session_id)))?;
        if !session.is_thread_active(target.resource_id, target.thread_id) {
            return Err(Failure(format!(
                "thread {} is not the current thread of session {}",
                target.thread_id, target.session_id
            )));
        }
        Ok(session)
    }
}

fn queued(notification: &NotificationInput, target: &NotificationTarget<'_>) -> QueuedSignal {
    let mut attributes = std::collections::BTreeMap::new();
    attributes.insert("id".to_owned(), notification.id.clone());
    attributes.insert("source".to_owned(), notification.source.clone());
    attributes.insert("kind".to_owned(), notification.kind.clone());
    attributes.insert(
        "priority".to_owned(),
        notification.priority.as_str().to_owned(),
    );
    QueuedSignal {
        id: notification.id.clone(),
        signal_type: "notification".to_owned(),
        state_id: notification.id.clone(),
        accepted_at_ms: notification.created_at_ms,
        created_at_ms: notification.created_at_ms,
        signal: StateSignal {
            tag_name: "notification".to_owned(),
            attributes,
            contents: notification.content.clone(),
        },
        record: json!({
            "id": notification.id,
            "threadId": target.thread_id,
            "resourceId": target.resource_id,
        }),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl<R: TurnRunner> SessionSignalPort for SessionSignalAdapter<R> {
    fn persist(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<(), Failure>> + Send {
        async move {
            let store = |error: notifications::NotificationStoreError| Failure(error.to_string());
            if notifications::get(&self.pool, target.thread_id, &notification.id)
                .await
                .map_err(store)?
                .is_some()
            {
                return Ok(());
            }
            let payload: Value = notification.metadata.clone();
            notifications::create_or_coalesce(
                &self.pool,
                &NewNotification {
                    id: &notification.id,
                    thread_id: target.thread_id,
                    source: &notification.source,
                    kind: &notification.kind,
                    priority: Some(notification.priority.as_str()),
                    summary: &notification.content,
                    payload: Some(&payload),
                    resource_id: Some(target.resource_id),
                    agent_id: Some(target.session_id),
                    source_id: notification.source_id.as_deref(),
                    dedupe_key: notification.dedupe_key.as_deref(),
                    coalesce_key: notification.coalesce_key.as_deref(),
                    attributes: None,
                    metadata: Some(&payload),
                    deliver_at_ms: None,
                    summary_at_ms: None,
                    delivery_reason: None,
                    now_ms: i64::try_from(now_ms()).unwrap_or(i64::MAX),
                },
            )
            .await
            .map_err(store)?;
            Ok(())
        }
    }

    fn thread_active(
        &self,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<bool, Failure>> + Send {
        let active = self.runs.blocking_run_on(target.thread_id).is_some();
        async move { Ok(active) }
    }

    fn signal_active_run(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<Acceptance, Failure>> + Send {
        let signal = queued(notification, target);
        async move {
            match self.signals.push(target.thread_id, signal) {
                Some(Enqueue::Accepted) => Ok(Acceptance::Delivered {
                    run_id: self
                        .runs
                        .blocking_run_on(target.thread_id)
                        .map(|run| run.run_id),
                }),
                Some(Enqueue::Full) => Ok(Acceptance::Deferred {
                    deliver_at_ms: now_ms() + DEFER_MS,
                }),
                Some(Enqueue::Closed) | None => self.start_idle_run(notification, target).await,
            }
        }
    }

    fn start_idle_run(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<Acceptance, Failure>> + Send {
        let signal = queued(notification, target);
        async move {
            let session = self.session_on(target)?;
            let prompt = leftover_prompt(std::slice::from_ref(&signal))
                .map_err(|error| Failure(error.0))?;
            send_message(&session, &self.runs, &self.runner, &self.startup, &prompt)
                .await
                .map_err(|error| Failure(error.0))?;
            Ok(Acceptance::Delivered { run_id: None })
        }
    }
}
