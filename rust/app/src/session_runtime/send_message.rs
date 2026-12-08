//! The `sendMessage` dispatch seam: the one turn call a live session makes.
//!
//! `TurnRunner` is the only thing the session side needs from the harness runtime. The
//! harness's `Runtime::run_turn(thread, resource, prompt) -> Result<Turn, FactoryError>`
//! implements it.

use factory_turn::FactoryError;
use mastra_harness::run::Turn;

use super::live::LiveSession;

/// Runs one turn of `prompt` on `thread` for `resource`.
pub trait TurnRunner: Sync {
    fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        prompt: &str,
    ) -> impl Future<Output = Result<Turn, FactoryError>> + Send;
}

/// Runs one turn of `prompt` on the session's current thread for its resource. The turn
/// counts as in flight until it returns, and its events update the pending approvals.
pub async fn send_message<R: TurnRunner>(
    session: &LiveSession,
    runner: &R,
    prompt: &str,
) -> Result<Turn, FactoryError> {
    let thread = session
        .current_thread()
        .ok_or_else(|| FactoryError("session has no thread to send to".to_owned()))?;
    session.begin_turn();
    let _turn = TurnGuard(session);
    let turn = runner
        .run_turn(&thread, session.resource_id(), prompt)
        .await?;
    session.record_events(&turn.events);
    Ok(turn)
}

struct TurnGuard<'a>(&'a LiveSession);

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        self.0.end_turn();
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Mutex;

    use factory_turn::FactoryError;
    use mastra_harness::run::Turn;
    use serde_json::{Map, Value, json};

    use super::{TurnRunner, send_message};
    use crate::session_runtime::test_registry;
    use crate::session_runtime::{SessionRegistry, SessionSpec};

    /// The real-dist recorded events of the `tool-then-text` case, where `ask_user` parks.
    const RECORDED: &str =
        include_str!("../../../parity/harness-recorder/fixtures/harness-session.json");

    fn recorded_events(case: &str) -> Vec<Value> {
        let fixture: Value = serde_json::from_str(RECORDED).unwrap_or_else(|e| panic!("{e}"));
        let cases = fixture["cases"].as_array().map_or(&[][..], Vec::as_slice);
        cases
            .iter()
            .find(|c| c["name"] == case)
            .and_then(|c| c["events"].as_array().cloned())
            .unwrap_or_else(|| panic!("no recorded case {case}"))
    }

    /// Records the thread each turn runs on and replies with fixed events.
    struct Scripted {
        threads: Mutex<Vec<String>>,
        events: Vec<Value>,
    }

    impl TurnRunner for Scripted {
        fn run_turn(
            &self,
            thread: &str,
            _resource: &str,
            _prompt: &str,
        ) -> impl Future<Output = Result<Turn, FactoryError>> + Send {
            self.threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(thread.to_owned());
            let turn = Turn {
                events: self.events.clone(),
                messages: Vec::new(),
            };
            async move { Ok(turn) }
        }
    }

    fn session_on(
        registry: &SessionRegistry,
        thread: &str,
    ) -> std::sync::Arc<crate::session_runtime::LiveSession> {
        registry
            .create_session(SessionSpec {
                id: "s1".to_owned(),
                owner_id: "owner-1".to_owned(),
                resource_id: "r1".to_owned(),
                resource_explicit: true,
                org_id: None,
                thread_id: Some(thread.to_owned()),
                project_id: None,
                initial_state: Map::new(),
                repo: None,
            })
            .unwrap_or_else(|e| panic!("{e}"))
    }

    #[tokio::test]
    async fn a_parked_tool_call_is_listed_as_a_pending_suspension() {
        let registry = test_registry();
        let session = session_on(&registry, "t1");
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: recorded_events("tool-then-text"),
        };
        send_message(&session, &runner, "Read the file.")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let pending = factory_live_sessions::live_sessions::LiveSession::pending_suspensions(
            session.as_ref(),
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].tool_name, "ask_user");
        assert_eq!(pending[0].tool_call_id, "call_fe4a8a9465319b665901");
    }

    #[tokio::test]
    async fn a_tool_end_clears_its_pending_suspension() {
        let registry = test_registry();
        let session = session_on(&registry, "t1");
        let mut events = recorded_events("tool-then-text");
        events.push(json!({"type": "tool_end", "toolCallId": "call_fe4a8a9465319b665901"}));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events,
        };
        send_message(&session, &runner, "Read the file.")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(
            factory_live_sessions::live_sessions::LiveSession::pending_suspensions(
                session.as_ref()
            )
            .is_empty()
        );
    }

    #[tokio::test]
    async fn a_turn_runs_on_the_session_thread_after_a_switch() {
        let registry = test_registry();
        let session = session_on(&registry, "t1");
        let switched = registry
            .create_session(SessionSpec {
                id: "s1".to_owned(),
                owner_id: "owner-1".to_owned(),
                resource_id: "r1".to_owned(),
                resource_explicit: true,
                org_id: None,
                thread_id: Some("t2".to_owned()),
                project_id: None,
                initial_state: Map::new(),
                repo: None,
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(std::sync::Arc::ptr_eq(&session, &switched));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        send_message(&session, &runner, "hi")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let threads = runner
            .threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(threads.as_slice(), ["t2".to_owned()]);
    }

    #[test]
    fn an_earlier_turn_ending_does_not_clear_running_during_a_later_turn() {
        let registry = test_registry();
        let session = session_on(&registry, "t1");
        session.begin_turn();
        session.begin_turn();
        session.end_turn();
        assert!(factory_live_sessions::live_sessions::LiveSession::is_running(session.as_ref()));
        session.end_turn();
        assert!(!factory_live_sessions::live_sessions::LiveSession::is_running(session.as_ref()));
    }
}
