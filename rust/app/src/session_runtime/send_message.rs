//! The `sendMessage` dispatch seam: the one turn call a live session makes.
//!
//! `TurnRunner` is the only thing the session side needs from the harness runtime. The
//! harness's `Runtime::run_turn(thread, resource, prompt) -> Result<Turn, FactoryError>`
//! implements it. Admission follows the shipped `#sendMessageUntilAdmitted`: a send waits out
//! another run on its thread, and fails when that run is parked on a prompt.

use std::sync::Arc;
use std::time::Duration;

use factory_live_sessions::live_runs::{BlockingRun, LiveRunRegistry, Reservation};
use factory_turn::FactoryError;
use mastra_harness::run::Turn;
use tokio::sync::watch;

use super::live::LiveSession;

const POLL_INTERVAL: Duration = Duration::from_millis(25);
const STILL_HELD: &str =
    "Your message wasn't sent: another run still holds this thread. Try again shortly.";
const PARKED: &str = "Your message wasn't sent: another agent's run on this thread is waiting for an answer to its own prompt.";

/// Runs one turn of `prompt` on `thread` for `resource`.
pub trait TurnRunner: Sync {
    fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        prompt: &str,
    ) -> impl Future<Output = Result<Turn, FactoryError>> + Send;
}

/// Runs one turn of `prompt` on the session's current thread for its resource. The thread is
/// held from admission until the turn returns, and the turn counts as in flight meanwhile.
/// Its events update the pending approvals.
pub async fn send_message<R: TurnRunner>(
    session: &LiveSession,
    runs: &Arc<LiveRunRegistry>,
    runner: &R,
    prompt: &str,
) -> Result<Turn, FactoryError> {
    // Subscribed before admission, so an abort while this send queues behind another run reaches it.
    let mut abort = session.abort_signal();
    let thread = session
        .current_thread()
        .ok_or_else(|| FactoryError("session has no thread to send to".to_owned()))?;
    let Some(_hold) = admit(runs, &thread, &mut abort).await? else {
        return Ok(aborted_turn());
    };
    if abort.has_changed().unwrap_or(false) {
        return Ok(aborted_turn());
    }
    session.begin_turn();
    let _turn = TurnGuard(session);
    let resource_id = session.resource_id();
    let turn = tokio::select! {
        biased;
        _ = abort.changed() => aborted_turn(),
        turn = runner.run_turn(&thread, &resource_id, prompt) => turn?,
    };
    session.record_events(&turn.events);
    Ok(turn)
}

fn aborted_turn() -> Turn {
    Turn {
        events: Vec::new(),
        messages: Vec::new(),
    }
}

/// Resolves on the next abort. A dropped sender never aborts, so the future stays pending.
async fn aborted(abort: &mut watch::Receiver<u64>) {
    if abort.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Admit a run on `thread`. While another run holds the thread, wait for it to end; fail when
/// it parks on a prompt, or when the same run still holds the thread after the wait. Yields
/// `None` when the session aborts while waiting, so the send is never admitted.
async fn admit(
    runs: &Arc<LiveRunRegistry>,
    thread: &str,
    abort: &mut watch::Receiver<u64>,
) -> Result<Option<Reservation>, FactoryError> {
    let mut last_blocker: Option<String> = None;
    loop {
        let blocking: BlockingRun = match runs.reserve(thread) {
            Ok(hold) => return Ok(Some(hold)),
            Err(blocking) => blocking,
        };
        if last_blocker.as_deref() == Some(blocking.run_id.as_str()) {
            return Err(FactoryError(STILL_HELD.to_owned()));
        }
        last_blocker = Some(blocking.run_id.clone());
        if !wait_until_free(runs, thread, abort).await? {
            return Ok(None);
        }
    }
}

/// Wait until no run holds `thread`. Fails at once when the holder is parked on a prompt.
/// Returns `false` when the session aborts first.
async fn wait_until_free(
    runs: &LiveRunRegistry,
    thread: &str,
    abort: &mut watch::Receiver<u64>,
) -> Result<bool, FactoryError> {
    loop {
        match runs.blocking_run_on(thread) {
            None => return Ok(true),
            Some(BlockingRun {
                suspended: true, ..
            }) => {
                return Err(FactoryError(PARKED.to_owned()));
            }
            Some(_) => tokio::select! {
                () = tokio::time::sleep(POLL_INTERVAL) => {}
                () = aborted(abort) => return Ok(false),
            },
        }
    }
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

    use std::sync::Arc;
    use std::time::Duration;

    use super::{PARKED, TurnRunner, send_message};
    use crate::session_runtime::{SessionRegistry, SessionSpec};
    use factory_live_sessions::live_runs::LiveRunRegistry;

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

    async fn session_on(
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
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"))
    }

    #[tokio::test]
    async fn a_parked_tool_call_is_listed_as_a_pending_suspension() {
        let registry = SessionRegistry::new();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1").await;
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: recorded_events("tool-then-text"),
        };
        send_message(&session, &runs, &runner, "Read the file.")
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
        let registry = SessionRegistry::new();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1").await;
        let mut events = recorded_events("tool-then-text");
        events.push(json!({"type": "tool_end", "toolCallId": "call_fe4a8a9465319b665901"}));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events,
        };
        send_message(&session, &runs, &runner, "Read the file.")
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
        let registry = SessionRegistry::new();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1").await;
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
            })
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(std::sync::Arc::ptr_eq(&session, &switched));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        send_message(&session, &runs, &runner, "hi")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let threads = runner
            .threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(threads.as_slice(), ["t2".to_owned()]);
    }

    #[tokio::test]
    async fn an_earlier_turn_ending_does_not_clear_running_during_a_later_turn() {
        let registry = SessionRegistry::new();
        let session = session_on(&registry, "t1").await;
        session.begin_turn();
        session.begin_turn();
        session.end_turn();
        assert!(factory_live_sessions::live_sessions::LiveSession::is_running(session.as_ref()));
        session.end_turn();
        assert!(!factory_live_sessions::live_sessions::LiveSession::is_running(session.as_ref()));
    }

    #[tokio::test]
    async fn a_send_waits_for_another_run_on_its_thread_to_end() {
        let registry = SessionRegistry::new();
        let session = session_on(&registry, "t1").await;
        let runs = Arc::new(LiveRunRegistry::default());
        runs.register_run("t1", "other", true);
        let releaser = Arc::clone(&runs);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            releaser.finish_run("other");
        });
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        send_message(&session, &runs, &runner, "hi")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let threads = runner
            .threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(threads.as_slice(), ["t1".to_owned()]);
    }

    #[tokio::test]
    async fn a_send_fails_when_another_run_on_its_thread_is_parked() {
        let registry = SessionRegistry::new();
        let session = session_on(&registry, "t1").await;
        let runs = Arc::new(LiveRunRegistry::default());
        runs.register_run("t1", "other", true);
        runs.mark_suspended("other");
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        let err = send_message(&session, &runs, &runner, "hi").await.err();
        assert_eq!(err.map(|e| e.0).as_deref(), Some(PARKED));
        assert!(
            runner
                .threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
    }

    /// An abort that lands while a send queues behind another run cancels that send: once the
    /// thread frees, the send runs no turn. Subscribing after admission would miss the abort.
    #[tokio::test]
    async fn an_abort_while_a_send_queues_behind_a_run_keeps_it_from_running() {
        let registry = SessionRegistry::new();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1").await;
        let blocker = runs
            .reserve("t1")
            .unwrap_or_else(|_| panic!("thread t1 must be free"));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        let (turn, ()) = tokio::join!(send_message(&session, &runs, &runner, "hello"), async {
            tokio::task::yield_now().await;
            session.abort_local();
            drop(blocker);
        });
        let turn = turn.unwrap_or_else(|e| panic!("{e}"));
        assert!(turn.events.is_empty());
        assert!(
            runner
                .threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
    }
}
