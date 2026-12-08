//! Production `NotificationSender`: applies the session's auth and the
//! active/idle policy, and enforces that a notification is persisted before the
//! runtime is signalled and before it is reported accepted.
//!
//! Port of `#sendNotificationSignalBatch` in the shipped core
//! (`run-registry-CCh16a_c.js`). The concrete session-signal port (the idle turn
//! entry and the active run's signal queue) is supplied by the live runtime; this
//! module owns no registry and no turn runner.

use std::collections::BTreeMap;
use std::future::Future;

use factory_integration_core::Failure;
use factory_integration_core::notification_sender::{
    Acceptance, ActiveBehavior, IdleBehavior, NotificationInput, NotificationSender,
    NotificationTarget,
};

/// Which notification record kind a signal carries, mirroring the shipped
/// `notification` and `notification-summary` tag names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationSignalTag {
    Notification,
    NotificationSummary,
}

/// A delivered-notification signal produced from due `mastra_notifications` rows.
#[derive(Clone, Debug, PartialEq)]
pub struct NotificationSignal {
    pub id: String,
    pub tag: NotificationSignalTag,
    pub contents: String,
    pub attributes: BTreeMap<String, String>,
    pub metadata: serde_json::Value,
    pub notification_ids: Vec<String>,
}

/// One dispatch unit handed to the live runtime: a signal plus its thread target and idle policy.
#[derive(Clone, Debug, PartialEq)]
pub struct NotificationTrigger {
    pub agent_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub signal: NotificationSignal,
    pub require_claimed_owner: bool,
    pub scopes: Option<Vec<String>>,
    pub idle_persist: bool,
    pub request_context: Option<serde_json::Value>,
}

/// The narrow runtime surface the sender drives. Implementations: the live
/// session runtime. Every method is awaited in the order `persist`, then
/// `thread_active`, then exactly one of the routes.
pub trait SessionSignalPort: Sync {
    /// Durably stores the notification record. Must succeed before any signal.
    fn persist(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<(), Failure>> + Send;

    /// Whether the target thread currently has an active run.
    fn thread_active(
        &self,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<bool, Failure>> + Send;

    /// Queues the signal onto the thread's active run.
    fn signal_active_run(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<Acceptance, Failure>> + Send;

    /// Starts an idle run on the thread with this signal.
    fn start_idle_run(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<Acceptance, Failure>> + Send;
}

/// Sends notifications to a live session through a [`SessionSignalPort`].
pub struct SessionNotificationSender<P> {
    port: P,
}

impl<P: SessionSignalPort> SessionNotificationSender<P> {
    pub fn new(port: P) -> Self {
        Self { port }
    }
}

/// Why a target is refused before anything is persisted.
fn refusal(target: &NotificationTarget<'_>) -> Option<&'static str> {
    let claimed = target
        .user
        .workos_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    if target.require_claimed_owner && !claimed {
        return Some("owner-not-claimed");
    }
    if target.user.organization_id.is_empty() {
        return Some("missing-organization");
    }
    None
}

impl<P: SessionSignalPort> NotificationSender for SessionNotificationSender<P> {
    async fn send_notification(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> Result<Acceptance, Failure> {
        if let Some(reason) = refusal(target) {
            return Ok(Acceptance::Blocked {
                reason: reason.to_owned(),
            });
        }
        self.port.persist(notification, target).await?;
        if self.port.thread_active(target).await? {
            return match target.active {
                ActiveBehavior::Persist => Ok(Acceptance::Persisted),
                ActiveBehavior::Deliver => self.port.signal_active_run(notification, target).await,
            };
        }
        match target.idle {
            IdleBehavior::Persist => Ok(Acceptance::Persisted),
            IdleBehavior::Discard => Ok(Acceptance::Discarded {
                reason: "idle-discard".to_owned(),
            }),
            IdleBehavior::Wake => self.port.start_idle_run(notification, target).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use factory_integration_core::notification_sender::Priority;
    use factory_integration_core::subscription_session::RequestUser;

    use super::*;

    #[derive(Default)]
    struct Recording {
        calls: Mutex<Vec<&'static str>>,
        active: bool,
        persist_fails: bool,
    }

    impl Recording {
        fn log(&self, call: &'static str) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(call);
            }
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().map(|c| c.clone()).unwrap_or_default()
        }
    }

    impl SessionSignalPort for &Recording {
        async fn persist(
            &self,
            _: &NotificationInput,
            _: &NotificationTarget<'_>,
        ) -> Result<(), Failure> {
            self.log("persist");
            if self.persist_fails {
                return Err(Failure("store unavailable".to_owned()));
            }
            Ok(())
        }

        async fn thread_active(&self, _: &NotificationTarget<'_>) -> Result<bool, Failure> {
            self.log("thread_active");
            Ok(self.active)
        }

        async fn signal_active_run(
            &self,
            _: &NotificationInput,
            _: &NotificationTarget<'_>,
        ) -> Result<Acceptance, Failure> {
            self.log("signal_active_run");
            Ok(Acceptance::Delivered {
                run_id: Some("run-active".to_owned()),
            })
        }

        async fn start_idle_run(
            &self,
            _: &NotificationInput,
            _: &NotificationTarget<'_>,
        ) -> Result<Acceptance, Failure> {
            self.log("start_idle_run");
            Ok(Acceptance::Delivered {
                run_id: Some("run-idle".to_owned()),
            })
        }
    }

    fn user(workos: Option<&str>) -> RequestUser {
        RequestUser {
            workos_id: workos.map(str::to_owned),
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
            metadata: serde_json::Value::Null,
            created_at_ms: 1,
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

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(future)
    }

    #[test]
    fn persists_before_signalling_an_active_run() {
        let port = Recording {
            active: true,
            ..Recording::default()
        };
        let sender = SessionNotificationSender::new(&port);
        let u = user(Some("wos_1"));
        let t = target(&u, &[], ActiveBehavior::Deliver, IdleBehavior::Wake);
        let got = block_on(sender.send_notification(&notification(), &t)).expect("send");
        assert_eq!(
            got,
            Acceptance::Delivered {
                run_id: Some("run-active".to_owned())
            }
        );
        assert_eq!(
            port.calls(),
            vec!["persist", "thread_active", "signal_active_run"]
        );
    }

    #[test]
    fn idle_wake_starts_a_run_after_persisting() {
        let port = Recording::default();
        let sender = SessionNotificationSender::new(&port);
        let u = user(Some("wos_1"));
        let t = target(&u, &[], ActiveBehavior::Deliver, IdleBehavior::Wake);
        let got = block_on(sender.send_notification(&notification(), &t)).expect("send");
        assert_eq!(
            got,
            Acceptance::Delivered {
                run_id: Some("run-idle".to_owned())
            }
        );
        assert_eq!(port.calls(), vec!["persist", "thread_active", "start_idle_run"]);
    }

    #[test]
    fn idle_discard_is_reported_not_signalled() {
        let port = Recording::default();
        let sender = SessionNotificationSender::new(&port);
        let u = user(Some("wos_1"));
        let t = target(&u, &[], ActiveBehavior::Deliver, IdleBehavior::Discard);
        let got = block_on(sender.send_notification(&notification(), &t)).expect("send");
        assert_eq!(
            got,
            Acceptance::Discarded {
                reason: "idle-discard".to_owned()
            }
        );
        assert!(!port.calls().contains(&"start_idle_run"));
    }

    #[test]
    fn active_persist_policy_never_signals_the_run() {
        let port = Recording {
            active: true,
            ..Recording::default()
        };
        let sender = SessionNotificationSender::new(&port);
        let u = user(Some("wos_1"));
        let t = target(&u, &[], ActiveBehavior::Persist, IdleBehavior::Wake);
        let got = block_on(sender.send_notification(&notification(), &t)).expect("send");
        assert_eq!(got, Acceptance::Persisted);
        assert!(!port.calls().contains(&"signal_active_run"));
    }

    #[test]
    fn unclaimed_owner_is_blocked_before_any_persist() {
        let port = Recording::default();
        let sender = SessionNotificationSender::new(&port);
        let u = user(None);
        let mut t = target(&u, &[], ActiveBehavior::Deliver, IdleBehavior::Wake);
        t.require_claimed_owner = true;
        let got = block_on(sender.send_notification(&notification(), &t)).expect("send");
        assert_eq!(
            got,
            Acceptance::Blocked {
                reason: "owner-not-claimed".to_owned()
            }
        );
        assert!(port.calls().is_empty());
    }

    #[test]
    fn failed_persist_is_an_error_and_never_accepted() {
        let port = Recording {
            persist_fails: true,
            ..Recording::default()
        };
        let sender = SessionNotificationSender::new(&port);
        let u = user(Some("wos_1"));
        let t = target(&u, &[], ActiveBehavior::Deliver, IdleBehavior::Wake);
        let got = block_on(sender.send_notification(&notification(), &t));
        assert!(got.is_err());
        assert_eq!(port.calls(), vec!["persist"]);
    }
}
