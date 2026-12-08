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

    fn session_on(&self, target: &NotificationTarget<'_>) -> Result<Arc<LiveSession>, Failure> {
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
    async fn persist(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> Result<(), Failure> {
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

    async fn thread_active(&self, target: &NotificationTarget<'_>) -> Result<bool, Failure> {
        Ok(self.runs.blocking_run_on(target.thread_id).is_some())
    }

    async fn signal_active_run(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> Result<Acceptance, Failure> {
        let signal = queued(notification, target);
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

    async fn start_idle_run(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> Result<Acceptance, Failure> {
        let signal = queued(notification, target);
        let session = self.session_on(target)?;
        let prompt =
            leftover_prompt(std::slice::from_ref(&signal)).map_err(|error| Failure(error.0))?;
        send_message(&session, &self.runs, &self.runner, &self.startup, &prompt)
            .await
            .map_err(|error| Failure(error.0))?;
        Ok(Acceptance::Delivered { run_id: None })
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use factory_integration_core::notification_sender::{
        Acceptance, ActiveBehavior, IdleBehavior, NotificationSender, Priority,
    };
    use factory_integration_core::subscription_session::RequestUser;
    use mastra_harness::run::{EventSink, Turn};
    use mastra_pg::notifications;
    use serde_json::Map;
    use sqlx::postgres::PgPoolOptions;

    use super::*;
    use crate::session_runtime::notification::SessionNotificationSender;
    use crate::session_runtime::{SessionSpec, TurnRunner, test_registry};

    const DDL: &str = include_str!("../../../mastra-pg/tests/fixtures/mastra_notifications.sql");

    /// Records the prompt of every turn the idle path starts.
    #[derive(Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);

    impl TurnRunner for Recorder {
        fn run_turn(
            &self,
            _sink: &dyn EventSink,
            _thread: &str,
            _resource: &str,
            _system: &str,
            prompt: &UserTurn,
        ) -> impl Future<Output = Result<Turn, FactoryError>> + Send {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(prompt.text.clone());
            async {
                Ok(Turn {
                    events: Vec::new(),
                    messages: Vec::new(),
                    parked: None,
                })
            }
        }
    }

    fn ok<T, E: std::fmt::Display>(result: Result<T, E>) -> T {
        result.unwrap_or_else(|e| panic!("{e}"))
    }

    fn database_url() -> String {
        std::env::var("SCARLETT_PG_TEST_URL")
            .unwrap_or_else(|_| panic!("SCARLETT_PG_TEST_URL must name a disposable database"))
    }

    /// A pool whose connections all search one fresh schema holding the notification table.
    async fn pg_pool(schema: &str) -> PgPool {
        let admin = ok(PgPool::connect(&database_url()).await);
        ok(
            sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
                .execute(&admin)
                .await,
        );
        ok(sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await);
        admin.close().await;
        let search_path = schema.to_owned();
        let pool = ok(PgPoolOptions::new()
            .max_connections(2)
            .after_connect(move |conn, _meta| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {search_path}"))
                        .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            })
            .connect(&database_url())
            .await);
        ok(sqlx::raw_sql(DDL).execute(&pool).await);
        pool
    }

    fn user() -> RequestUser {
        RequestUser {
            workos_id: Some("w1".to_owned()),
            organization_id: "org_1".to_owned(),
        }
    }

    fn notification() -> NotificationInput {
        NotificationInput {
            id: "n1".to_owned(),
            source: "gitlab".to_owned(),
            kind: "comment".to_owned(),
            priority: Priority::Medium,
            content: "hello".to_owned(),
            metadata: json!({}),
            created_at_ms: 1_700_000_000_000,
            dedupe_key: None,
            coalesce_key: None,
            source_id: None,
        }
    }

    fn target<'a>(
        user: &'a RequestUser,
        scopes: &'a [String],
        active: ActiveBehavior,
        idle: IdleBehavior,
    ) -> NotificationTarget<'a> {
        NotificationTarget {
            session_id: "s1",
            thread_id: "t1",
            resource_id: "r1",
            user,
            scopes,
            require_claimed_owner: false,
            active,
            idle,
        }
    }

    /// A live session on thread `t1`, so the adapter's session lookup resolves.
    fn live_session(registry: &SessionRegistry) {
        ok(registry.create_session(SessionSpec {
            id: "s1".to_owned(),
            owner_id: "owner-1".to_owned(),
            resource_id: "r1".to_owned(),
            resource_explicit: true,
            org_id: None,
            thread_id: Some("t1".to_owned()),
            project_id: None,
            initial_state: Map::new(),
            repo: None,
        }));
    }

    fn adapter(
        pool: PgPool,
        registry: &Arc<SessionRegistry>,
        runs: &Arc<LiveRunRegistry>,
        signals: &Arc<ThreadSignals>,
        prompts: &Arc<Mutex<Vec<String>>>,
    ) -> SessionSignalAdapter<Recorder> {
        SessionSignalAdapter::new(
            pool,
            Arc::clone(registry),
            Arc::clone(runs),
            Recorder(Arc::clone(prompts)),
            StartupPrompt::default(),
            Arc::clone(signals),
        )
    }

    #[tokio::test]
    #[ignore = "needs SCARLETT_PG_TEST_URL naming a disposable PostgreSQL database"]
    async fn active_run_takes_the_notification_into_its_queue() {
        let pool = pg_pool("wl7_active").await;
        let registry = Arc::new(test_registry());
        live_session(&registry);
        let runs = Arc::new(LiveRunRegistry::default());
        let signals = Arc::new(ThreadSignals::default());
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let queue = signals.open("t1");
        runs.register_run("t1", "run-a", true);
        let sender = SessionNotificationSender::new(adapter(
            pool.clone(),
            &registry,
            &runs,
            &signals,
            &prompts,
        ));

        let user = user();
        let scopes = Vec::new();
        let acceptance = ok(sender
            .send_notification(
                &notification(),
                &target(&user, &scopes, ActiveBehavior::Deliver, IdleBehavior::Wake),
            )
            .await);

        assert!(matches!(
            &acceptance,
            Acceptance::Delivered { run_id: Some(id) } if id == "run-a"
        ));
        let drained = queue.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].id, "n1");
        assert!(
            prompts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "an active run must not start a second turn"
        );
        assert!(ok(notifications::get(&pool, "t1", "n1").await).is_some());
    }

    #[tokio::test]
    #[ignore = "needs SCARLETT_PG_TEST_URL naming a disposable PostgreSQL database"]
    async fn idle_thread_starts_a_run_carrying_the_notification() {
        let pool = pg_pool("wl7_idle").await;
        let registry = Arc::new(test_registry());
        live_session(&registry);
        let runs = Arc::new(LiveRunRegistry::default());
        let signals = Arc::new(ThreadSignals::default());
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let sender = SessionNotificationSender::new(adapter(
            pool.clone(),
            &registry,
            &runs,
            &signals,
            &prompts,
        ));

        let user = user();
        let scopes = Vec::new();
        let acceptance = ok(sender
            .send_notification(
                &notification(),
                &target(&user, &scopes, ActiveBehavior::Deliver, IdleBehavior::Wake),
            )
            .await);

        assert!(matches!(acceptance, Acceptance::Delivered { run_id: None }));
        let sent = prompts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("hello"), "prompt: {}", sent[0]);
        assert!(ok(notifications::get(&pool, "t1", "n1").await).is_some());
    }

    #[test]
    fn a_signal_left_when_the_run_closes_is_carried_by_the_follow_up_turn() {
        let signals = ThreadSignals::default();
        let queue = signals.open("t1");
        let user = user();
        let scopes = Vec::new();
        let item = queued(
            &notification(),
            &target(&user, &scopes, ActiveBehavior::Deliver, IdleBehavior::Wake),
        );
        assert!(matches!(queue.push(item), Enqueue::Accepted));

        let leftover = signals.close("t1", &queue);
        let prompt = ok(leftover_prompt(&leftover));

        assert_eq!(leftover.len(), 1);
        assert!(prompt.text.contains("hello"), "prompt: {}", prompt.text);
    }
}
