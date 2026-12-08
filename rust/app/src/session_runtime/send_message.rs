//! The `sendMessage` dispatch seam: the one turn call a live session makes.
//!
//! `TurnRunner` is the only thing the session side needs from the harness runtime. The
//! harness's `Runtime::run_turn(thread, resource, system, prompt) -> Result<Turn, FactoryError>`
//! implements it. Admission follows the shipped `#sendMessageUntilAdmitted`: a send waits out
//! another run on its thread, and fails when that run is parked on a prompt.

use std::sync::Arc;
use std::time::Duration;

use factory_live_sessions::live_runs::{BlockingRun, LiveRunRegistry, Reservation};
use factory_live_sessions::session_sandbox_start::HostError;
use factory_turn::FactoryError;
use mastra_harness::messages::UserTurn;
use mastra_harness::run::{EventSink, Turn};
use serde_json::Value;

use super::live::LiveSession;
use super::prompt_context::{StartupPrompt, system_prompt};

const POLL_INTERVAL: Duration = Duration::from_millis(25);
const STILL_HELD: &str =
    "Your message wasn't sent: another run still holds this thread. Try again shortly.";
const PARKED: &str = "Your message wasn't sent: another agent's run on this thread is waiting for an answer to its own prompt.";

/// Runs one turn of `prompt` on `thread` for `resource`, under the system prompt `system`.
pub trait TurnRunner: Sync {
    fn run_turn(
        &self,
        sink: &dyn EventSink,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
    ) -> impl Future<Output = Result<Turn, FactoryError>> + Send;
}

/// Writes the thread metadata a send records, awaiting each write on the caller's runtime.
pub trait AsyncThreadMetadata: Sync {
    fn set_metadata(
        &self,
        thread_id: &str,
        key: &str,
        value: Value,
    ) -> impl Future<Output = Result<(), HostError>> + Send;
}

/// Runs one turn of `prompt` on the session's current thread for its resource. The thread is
/// held from admission until the turn returns, and the turn counts as in flight meanwhile.
/// Its events update the pending approvals.
pub async fn send_message<R: TurnRunner, T: AsyncThreadMetadata>(
    session: &LiveSession,
    runs: &Arc<LiveRunRegistry>,
    runner: &R,
    threads: &T,
    startup: &StartupPrompt,
    prompt: &UserTurn,
) -> Result<Turn, FactoryError> {
    let thread = session
        .current_thread()
        .ok_or_else(|| FactoryError("session has no thread to send to".to_owned()))?;
    let _hold = admit(runs, &thread).await?;
    session.begin_turn();
    let _turn = TurnGuard(session);
    let system = system_prompt(session, startup).await;
    let turn = runner
        .run_turn(session, &thread, session.resource_id(), &system, prompt)
        .await?;
    persist_token_usage(session, threads, &thread).await?;
    Ok(turn)
}

/// Write the session tally to the thread's `tokenUsage` metadata, so a later resume restores it.
/// The shipped runtime writes it per step; this writes the tally once the turn's events are in,
/// so a restart mid-turn loses that turn's steps (see the per-step feed the integrator owns).
async fn persist_token_usage<T: AsyncThreadMetadata>(
    session: &LiveSession,
    threads: &T,
    thread: &str,
) -> Result<(), FactoryError> {
    threads
        .set_metadata(thread, "tokenUsage", session.token_usage())
        .await
        .map_err(|HostError(message)| FactoryError(message))
}

/// Admit a run on `thread`. While another run holds the thread, wait for it to end; fail when
/// it parks on a prompt, or when the same run still holds the thread after the wait.
async fn admit(runs: &Arc<LiveRunRegistry>, thread: &str) -> Result<Reservation, FactoryError> {
    let mut last_blocker: Option<String> = None;
    loop {
        let blocking: BlockingRun = match runs.reserve(thread) {
            Ok(hold) => return Ok(hold),
            Err(blocking) => blocking,
        };
        if last_blocker.as_deref() == Some(blocking.run_id.as_str()) {
            return Err(FactoryError(STILL_HELD.to_owned()));
        }
        last_blocker = Some(blocking.run_id.clone());
        wait_until_free(runs, thread).await?;
    }
}

/// Wait until no run holds `thread`. Fails at once when the holder is parked on a prompt.
async fn wait_until_free(runs: &LiveRunRegistry, thread: &str) -> Result<(), FactoryError> {
    loop {
        match runs.blocking_run_on(thread) {
            None => return Ok(()),
            Some(BlockingRun {
                suspended: true, ..
            }) => {
                return Err(FactoryError(PARKED.to_owned()));
            }
            Some(_) => tokio::time::sleep(POLL_INTERVAL).await,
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
    use mastra_harness::messages::UserTurn;
    use mastra_harness::run::Turn;
    use serde_json::{Map, Value, json};

    use std::sync::Arc;
    use std::time::Duration;

    use super::{AsyncThreadMetadata, PARKED, TurnRunner, send_message};
    use crate::session_runtime::prompt_context::StartupPrompt;
    use crate::session_runtime::{SessionRegistry, SessionSpec, test_registry};
    use factory_live_sessions::live_runs::LiveRunRegistry;
    use factory_live_sessions::session_sandbox_start::HostError;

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
            sink: &dyn mastra_harness::run::EventSink,
            thread: &str,
            _resource: &str,
            _system: &str,
            _prompt: &UserTurn,
        ) -> impl Future<Output = Result<Turn, FactoryError>> + Send {
            self.threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(thread.to_owned());
            let events = self.events.clone();
            async move {
                for event in &events {
                    sink.emit(event);
                }
                Ok(Turn {
                    run_id: "run-scripted".to_owned(),
                    events,
                    messages: Vec::new(),
                    parked: None,
                })
            }
        }
    }

    /// Records the thread metadata each turn writes.
    #[derive(Default)]
    struct Metadata {
        written: Mutex<Vec<(String, String, Value)>>,
    }

    impl AsyncThreadMetadata for Metadata {
        async fn set_metadata(
            &self,
            thread_id: &str,
            key: &str,
            value: Value,
        ) -> Result<(), HostError> {
            self.written
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((thread_id.to_owned(), key.to_owned(), value));
            Ok(())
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
                saved_usage: None,
            })
            .unwrap_or_else(|e| panic!("{e}"))
    }

    #[tokio::test]
    async fn a_parked_tool_call_is_listed_as_a_pending_suspension() {
        let registry = test_registry();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1");
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: recorded_events("tool-then-text"),
        };
        send_message(
            &session,
            &runs,
            &runner,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("Read the file."),
        )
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
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1");
        let mut events = recorded_events("tool-then-text");
        events.push(json!({"type": "tool_end", "toolCallId": "call_fe4a8a9465319b665901"}));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events,
        };
        send_message(
            &session,
            &runs,
            &runner,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("Read the file."),
        )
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
        let runs = Arc::new(LiveRunRegistry::default());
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
                saved_usage: None,
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(std::sync::Arc::ptr_eq(&session, &switched));
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        send_message(
            &session,
            &runs,
            &runner,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("hi"),
        )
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

    #[tokio::test]
    async fn a_send_waits_for_another_run_on_its_thread_to_end() {
        let registry = test_registry();
        let session = session_on(&registry, "t1");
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
        send_message(
            &session,
            &runs,
            &runner,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("hi"),
        )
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
        let registry = test_registry();
        let session = session_on(&registry, "t1");
        let runs = Arc::new(LiveRunRegistry::default());
        runs.register_run("t1", "other", true);
        runs.mark_suspended("other");
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: Vec::new(),
        };
        let err = send_message(
            &session,
            &runs,
            &runner,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("hi"),
        )
        .await
        .err();
        assert_eq!(err.map(|e| e.0).as_deref(), Some(PARKED));
        assert!(
            runner
                .threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_turn_persists_the_session_tally_to_its_thread() {
        let registry = test_registry();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1");
        let runner = Scripted {
            threads: Mutex::new(Vec::new()),
            events: vec![json!({
                "type": "usage_update",
                "usage": {"promptTokens": 3, "completionTokens": 2, "totalTokens": 5}
            })],
        };
        let metadata = Metadata::default();
        for _ in 0..2 {
            send_message(
                &session,
                &runs,
                &runner,
                &metadata,
                &StartupPrompt::default(),
                &UserTurn::text("hi"),
            )
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        }
        let written = metadata
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(written.len(), 2);
        assert_eq!(written[1].0, "t1");
        assert_eq!(written[1].1, "tokenUsage");
        assert_eq!(written[1].2["promptTokens"], json!(6));
        assert_eq!(written[1].2["totalTokens"], json!(10));
    }

    /// One Anthropic message stream carrying `text`, in the event order the provider sends.
    fn anthropic_stream(text: &str) -> String {
        let events = [
            ("message_start", json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": "claude-test-model", "content": [], "stop_reason": null, "usage": {"input_tokens": 3, "output_tokens": 0}}})),
            ("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
            ("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})),
            ("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
            ("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null}, "usage": {"output_tokens": 2}})),
            ("message_stop", json!({"type": "message_stop"})),
        ];
        events
            .iter()
            .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
            .collect()
    }

    /// Serves one `POST` to a local listener with the full HTTP `response`. Resolves to the
    /// base URL to send to and the request head the listener received.
    async fn serve_once(response: String) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let base_url = format!(
            "http://{}",
            listener.local_addr().unwrap_or_else(|e| panic!("{e}"))
        );
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap_or_else(|e| panic!("{e}"));
            let mut received = Vec::new();
            let head_end = loop {
                let mut chunk = [0u8; 4096];
                let n = socket.read(&mut chunk).await.unwrap_or_else(|e| panic!("{e}"));
                assert!(n > 0, "the request ended before its head");
                received.extend_from_slice(&chunk[..n]);
                if let Some(at) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let head = String::from_utf8_lossy(&received[..head_end]).into_owned();
            let length: usize = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())?
                })
                .unwrap_or(0);
            while received.len() < head_end + length {
                let mut chunk = [0u8; 4096];
                let n = socket.read(&mut chunk).await.unwrap_or_else(|e| panic!("{e}"));
                assert!(n > 0, "the request ended before its body");
                received.extend_from_slice(&chunk[..n]);
            }
            socket
                .write_all(response.as_bytes())
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            head
        });
        (base_url, served)
    }

    /// Serves one successful Anthropic message stream carrying `text`.
    async fn serve_anthropic_once(text: &str) -> (String, tokio::task::JoinHandle<String>) {
        let body = anthropic_stream(text);
        serve_once(format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        ))
        .await
    }

    #[tokio::test]
    async fn a_rejected_key_fails_the_turn_and_the_next_send_still_runs() {
        let registry = test_registry();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1");
        let model = || {
            mastra_harness::request::Model::new(
                "claude-test-model",
                "anthropic",
                mastra_harness::request::Wire::Anthropic,
            )
        };
        let rejection = json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}}).to_string();
        let (rejected_url, rejected) = serve_once(format!(
            "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{rejection}",
            rejection.len()
        ))
        .await;
        let runtime = crate::session_runtime::harness_runtime(model(), rejected_url, "bad-key", runs.clone())
            .unwrap_or_else(|e| panic!("{e}"));
        let failed = send_message(
            &session,
            &runs,
            &runtime,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("ping"),
        )
        .await;
        let rejected_turn = failed.unwrap_or_else(|e| panic!("{e}"));
        assert!(
            rejected_turn
                .events
                .iter()
                .any(|event| event["type"] == "error" && event.to_string().contains("invalid x-api-key")),
            "{:?}",
            rejected_turn.events
        );
        let head = rejected.await.unwrap_or_else(|e| panic!("{e}")).to_ascii_lowercase();
        assert!(head.contains("x-api-key: bad-key\r\n"), "{head}");

        let (ok_url, ok) = serve_anthropic_once("recovered reply").await;
        let runtime = crate::session_runtime::harness_runtime(model(), ok_url, "good-key", runs.clone())
            .unwrap_or_else(|e| panic!("{e}"));
        let turn = send_message(
            &session,
            &runs,
            &runtime,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("ping again"),
        )
        .await
        .unwrap_or_else(|e| panic!("{e}"));
        let head = ok.await.unwrap_or_else(|e| panic!("{e}")).to_ascii_lowercase();
        assert!(head.contains("x-api-key: good-key\r\n"), "{head}");
        assert!(
            turn.events
                .iter()
                .any(|event| event.to_string().contains("recovered reply")),
            "{:?}",
            turn.events
        );
    }

    #[tokio::test]
    async fn a_turn_sends_its_resolved_key_to_the_provider_and_streams_the_reply() {
        let (base_url, served) = serve_anthropic_once("pong from provider").await;
        let registry = test_registry();
        let runs = Arc::new(LiveRunRegistry::default());
        let session = session_on(&registry, "t1");
        let runtime = crate::session_runtime::harness_runtime(
            mastra_harness::request::Model::new(
                "claude-test-model",
                "anthropic",
                mastra_harness::request::Wire::Anthropic,
            ),
            base_url,
            "key-123",
            runs.clone(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let turn = send_message(
            &session,
            &runs,
            &runtime,
            &Metadata::default(),
            &StartupPrompt::default(),
            &UserTurn::text("ping"),
        )
        .await
        .unwrap_or_else(|e| panic!("{e}"));
        let head = served.await.unwrap_or_else(|e| panic!("{e}")).to_ascii_lowercase();
        assert!(head.starts_with("post /v1/messages "), "{head}");
        assert!(head.contains("x-api-key: key-123\r\n"), "{head}");
        assert!(
            turn.events
                .iter()
                .any(|event| event.to_string().contains("pong from provider")),
            "{:?}",
            turn.events
        );
    }

    #[test]
    fn a_switch_restores_the_saved_tally_of_the_new_thread() {
        let registry = test_registry();
        let session = session_on(&registry, "t1");
        registry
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
                saved_usage: Some(json!({"totalTokens": 7})),
            })
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(session.token_usage()["totalTokens"], json!(7));
    }
}
