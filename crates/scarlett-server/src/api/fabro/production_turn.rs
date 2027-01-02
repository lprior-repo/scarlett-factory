use std::sync::Arc;

use crate::units::factory_scarlett_api_agent_controller::{
    ControllerTurnRuntime, FabroTurnHandle, FabroTurnOutcome, abort_fabro_turn,
};
use crate::units::{
    ProjectReads,
    fabro::sessions::{
        ControllerRequest, Scope, TurnEventSink, TurnFailure, TurnOutcome, acknowledge_capture,
    },
};

use super::events::{EventTranslator, turn_failure};

async fn drain_journal(
    controller: &ControllerRequest,
    translator: &mut EventTranslator,
    events: &TurnEventSink,
) -> Result<(), TurnFailure> {
    loop {
        let replay = controller
            .store
            .controller_replay(
                &controller.scope,
                &controller.session_id,
                &controller.turn_id,
            )
            .await
            .map_err(|error| turn_failure(error.to_string(), translator.output.clone()))?;
        let Some(next) = replay.pending.first() else {
            return Ok(());
        };
        let seq = next.seq;
        let event = next.event.clone();
        let emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let inner = events.clone();
        let flag = emitted.clone();
        let journaled: TurnEventSink = Arc::new(move |name, properties, _| {
            let inner = inner.clone();
            let flag = flag.clone();
            Box::pin(async move {
                if flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return Err(
                        "Controller journal event produced multiple session events".to_owned(),
                    );
                }
                (inner)(name, properties, Some(seq)).await
            })
        });
        translator.apply(event, &journaled).await?;
        if !emitted.load(std::sync::atomic::Ordering::SeqCst) {
            acknowledge_capture(controller.commands.clone(), seq)
                .await
                .map_err(|error| turn_failure(error, translator.output.clone()))?;
        }
    }
}

pub(super) async fn drive_controller_turn(
    handle: FabroTurnHandle,
    events: TurnEventSink,
    cancel: tokio_util::sync::CancellationToken,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
    scope: Scope,
    turn_id: String,
    controller: Option<ControllerRequest>,
) -> TurnOutcome {
    let FabroTurnHandle {
        run_id,
        session_id,
        events: mut receiver,
        outcome,
    } = handle;
    let mut outcome = Box::pin(outcome);
    let mut translator = EventTranslator::new(turn_id);
    let mut terminal = None;
    let mut failure = None;
    let mut stopping = false;
    let mut periodic = tokio::time::interval(std::time::Duration::from_millis(250));
    periodic.tick().await;
    if let Some(controller) = controller.as_ref()
        && let Err(error) = drain_journal(controller, &mut translator, &events).await
    {
        failure = Some(
            match abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await {
                true => error,
                false => abort_failure(&translator.output),
            },
        );
    }
    while failure.is_none() {
        tokio::select! {
            result = &mut outcome => {
                terminal = Some(result);
                break;
            }
            event = receiver.recv() => {
                match event {
                    Some(event) => {
                        let result = match controller.as_ref() {
                            Some(controller) => drain_journal(controller, &mut translator, &events).await,
                            None => translator.apply(event, &events).await,
                        };
                        if let Err(error) = result {
                            failure = Some(match abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await {
                                true => error,
                                false => abort_failure(&translator.output),
                            });
                            break;
                        }
                    }
                    None => {
                        if let Some(controller) = controller.as_ref()
                            && let Err(error) = drain_journal(controller, &mut translator, &events).await
                        {
                            failure = Some(error);
                            break;
                        }
                        failure = Some(turn_failure("Controller event stream closed before its outcome".to_owned(), translator.output.clone()));
                        break;
                    }
                }
            }
            _ = periodic.tick(), if controller.is_some() => {
                if let Some(controller) = controller.as_ref()
                    && let Err(error) = drain_journal(controller, &mut translator, &events).await
                {
                    failure = Some(error);
                    break;
                }
            }
            _ = cancel.cancelled(), if !stopping => {
                stopping = true;
                match abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await {
                    true => {}
                    false => {
                        failure = Some(abort_failure(&translator.output));
                        break;
                    }
                }
            }
        }
    }
    if failure.is_none() {
        if let Some(controller) = controller.as_ref()
            && let Err(error) = drain_journal(controller, &mut translator, &events).await
        {
            failure = Some(error);
        }
    }
    if failure.is_none() {
        loop {
            match receiver.try_recv() {
                Ok(event) => {
                    let result = match controller.as_ref() {
                        Some(controller) => {
                            drain_journal(controller, &mut translator, &events).await
                        }
                        None => translator.apply(event, &events).await,
                    };
                    if let Err(error) = result {
                        failure = Some(error);
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    }
    if let Some(failure) = failure {
        return TurnOutcome::Failed(failure);
    }
    match terminal {
        Some(Ok(FabroTurnOutcome::Succeeded)) => TurnOutcome::Succeeded {
            output: translator.output,
        },
        Some(Ok(FabroTurnOutcome::Cancelled)) => TurnOutcome::Interrupted,
        Some(Ok(FabroTurnOutcome::Failed(error))) => {
            TurnOutcome::Failed(turn_failure(error, translator.output))
        }
        Some(Err(error)) => TurnOutcome::Failed(turn_failure(
            format!("Controller outcome unavailable: {error}"),
            translator.output,
        )),
        None => TurnOutcome::Failed(turn_failure(
            "Controller event stream closed before its outcome".to_owned(),
            translator.output,
        )),
    }
}

const ABORT_ATTEMPTS: usize = 3;

fn abort_failure(output: &Option<String>) -> TurnFailure {
    turn_failure(
        "Failed to abort the running controller turn.".to_owned(),
        output.clone(),
    )
}

async fn abort_controller_turn(
    runtime: &ControllerTurnRuntime,
    storage: &ProjectReads,
    scope: &Scope,
    session_id: &str,
    run_id: &str,
) -> bool {
    for attempt in 1..=ABORT_ATTEMPTS {
        match abort_fabro_turn(
            runtime,
            storage,
            &scope.org_id,
            &scope.user_id,
            &scope.project_id,
            session_id,
            run_id,
        )
        .await
        {
            Ok(true) => return true,
            Ok(false) => {
                tracing::error!(attempt, "controller turn abort reported no active run");
            }
            Err(error) => {
                tracing::error!(attempt, %error, "controller turn abort failed");
            }
        }
    }
    tracing::error!("controller turn abort failed after {ABORT_ATTEMPTS} attempts");
    false
}

pub(super) fn failed_turn(error: String, output: Option<String>) -> TurnOutcome {
    TurnOutcome::Failed(turn_failure(error, output))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::drive_controller_turn;
    use crate::units::fabro::sessions::{Scope, SessionEvent, TurnEventSink, TurnOutcome, Ulid};
    use crate::units::factory_scarlett_api_agent_controller::{
        ControllerTurnRuntime, FabroTurnHandle,
    };

    fn recording_sink() -> (TurnEventSink, Arc<Mutex<Vec<(String, Value)>>>) {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let output = recorded.clone();
        let sink: TurnEventSink = Arc::new(
            move |name: &'static str, properties: Value, _controller_seq| {
                let output = output.clone();
                Box::pin(async move {
                    output
                        .lock()
                        .map_err(|_| "sink poisoned".to_owned())?
                        .push((name.to_owned(), properties.clone()));
                    Ok(SessionEvent {
                        seq: 1,
                        session_id: Ulid::new(),
                        run_id: Ulid::new(),
                        ts: jiff::Timestamp::UNIX_EPOCH,
                        event: name.to_owned(),
                        properties,
                    })
                })
            },
        );
        (sink, recorded)
    }

    fn runtime() -> Arc<ControllerTurnRuntime> {
        let pool = sqlx::PgPool::connect_lazy("postgres://factory@127.0.0.1:1/scarlett_test")
            .expect("lazy pool");
        Arc::new(ControllerTurnRuntime::from_env(
            pool,
            Arc::new(scarlett_runtime::live_sessions::live_runs::LiveRunRegistry::default()),
            None,
            None,
        ))
    }

    fn storage() -> crate::units::ProjectReads {
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            "postgres://factory@127.0.0.1:1/scarlett_test",
        )
    }

    #[tokio::test]
    async fn stream_closed_before_outcome_is_a_failure_not_a_success() {
        let (events, receiver) = tokio::sync::mpsc::channel(32);
        events
            .send(json!({"type":"message_start","message":{"id":"message-1","role":"assistant","content":{"parts":[],"metadata":{"modelId":"model-1","provider":"provider-1"}}}}))
            .await
            .expect("send start");
        events
            .send(json!({"type":"message_update","id":"message-1","event":{"type":"text-delta","delta":"partial"}}))
            .await
            .expect("send delta");
        events
            .send(json!({"type":"message_end","id":"message-1","usage":{"input":3,"output":2}}))
            .await
            .expect("send end");
        drop(events);
        let (_outcome_sender, outcome) = tokio::sync::oneshot::channel();
        let handle = FabroTurnHandle {
            run_id: "run-1".to_owned(),
            session_id: "session-1".to_owned(),
            events: receiver,
            outcome,
        };
        let (sink, recorded) = recording_sink();
        let result = drive_controller_turn(
            handle,
            sink,
            tokio_util::sync::CancellationToken::new(),
            runtime(),
            storage(),
            Scope::new("org", "project"),
            "turn-1".to_owned(),
            None,
        )
        .await;
        let TurnOutcome::Failed(failure) = result else {
            panic!("a closed event stream must fail the turn");
        };
        assert_eq!(
            failure.error,
            "Controller event stream closed before its outcome"
        );
        assert_eq!(failure.output.as_deref(), Some("partial"));
        assert_eq!(failure.code, "agent_error");
        let events = recorded.lock().expect("recorded");
        let messages: Vec<_> = events
            .iter()
            .filter(|(name, _)| name == "run.session.assistant_message")
            .collect();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].1["usage"], json!({"input":3,"output":2}));
    }
}
