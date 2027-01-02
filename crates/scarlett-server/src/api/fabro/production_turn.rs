use std::sync::Arc;

use crate::units::factory_scarlett_api_agent_controller::{
    ControllerTurnRuntime, FabroTurnHandle, FabroTurnOutcome, abort_fabro_turn,
};
use crate::units::{
    ProjectReads,
    fabro::sessions::{Scope, TurnEventSink, TurnFailure, TurnOutcome},
};

use super::events::{EventTranslator, turn_failure};

pub(super) async fn drive_controller_turn(
    handle: FabroTurnHandle,
    events: TurnEventSink,
    cancel: tokio_util::sync::CancellationToken,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
    scope: Scope,
    turn_id: String,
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
    loop {
        tokio::select! {
            result = &mut outcome => {
                terminal = Some(result);
                break;
            }
            event = receiver.recv() => {
                match event {
                    Some(event) => {
                        if let Err(error) = translator.apply(event, &events).await {
                            abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await;
                            return TurnOutcome::Failed(error);
                        }
                    }
                    None => {
                        failure = Some(turn_failure("Controller event stream closed before its outcome".to_owned(), translator.output.clone()));
                        break;
                    }
                }
            }
            _ = cancel.cancelled(), if !stopping => {
                stopping = true;
                abort_controller_turn(&runtime, &storage, &scope, &session_id, &run_id).await;
            }
        }
    }
    if failure.is_none() {
        loop {
            match receiver.try_recv() {
                Ok(event) => {
                    if let Err(error) = translator.apply(event, &events).await {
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
