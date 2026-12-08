//! Port of the kickoff leg of `#dispatchPendingStart` (dispatcher.js:2590-2630) and of `awaitNotification`
//! with `requireDelivery = true` (dispatcher.js:354-372).

use crate::StartError;
use crate::run_watch::{self, RunWatch};
use crate::session::{KickoffSignal, RunHost, SendError, SignalAccepted, SignalAction};
use mastra_contracts::factory_dispatch_errors::FailureCode;

/// `factory-kickoff:<kickoffKey>`: the first send's dedupe key.
pub fn initial_dedupe_key(kickoff_key: &str) -> String {
    format!("factory-kickoff:{kickoff_key}")
}

/// `factory-kickoff:<kickoffKey>:retry:<attempts>:<generation>`: the key of each redelivery.
pub fn retry_dedupe_key(kickoff_key: &str, attempts: i64, generation: u32) -> String {
    format!("factory-kickoff:{kickoff_key}:retry:{attempts}:{generation}")
}

/// `factory-kickoff:<kickoffKey>:<attempts>`: the run-start id `recordRunStart` writes.
pub fn kickoff_run_id(kickoff_key: &str, attempts: i64) -> String {
    format!("factory-kickoff:{kickoff_key}:{attempts}")
}

/// The pending-start record fields the kickoff reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KickoffRecord {
    pub id: String,
    pub message: String,
    pub kickoff_key: String,
    pub attempts: i64,
}

fn delivery_failed(message: impl Into<String>) -> StartError {
    StartError::failed(FailureCode::NotificationDeliveryFailed, message)
}

/// `awaitNotification(send, true)`: classify one send's outcome.
pub async fn classify_delivery<H: RunHost>(
    host: &mut H,
    sent: Result<Option<SignalAccepted>, SendError>,
) -> Result<SignalAccepted, StartError> {
    let accepted = match sent {
        Err(SendError::Dispatch(error)) => return Err(error),
        Err(SendError::Raw(message)) => {
            return Err(delivery_failed(format!(
                "Factory notification delivery failed: {message}"
            )));
        }
        Ok(None) => {
            return Err(delivery_failed(
                "Factory notification was persisted without agent delivery.",
            ));
        }
        Ok(Some(accepted)) => accepted,
    };
    match &accepted.action {
        SignalAction::Deliver => Ok(accepted),
        SignalAction::Wake => {
            if !accepted.has_output {
                return Err(delivery_failed("Factory notification wake had no output."));
            }
            host.consume_wake_output().await.map_err(|message| {
                delivery_failed(format!("Factory notification delivery failed: {message}"))
            })?;
            Ok(accepted)
        }
        SignalAction::Other(action) => Err(delivery_failed(format!(
            "Factory notification did not reach the agent ({action})."
        ))),
    }
}

async fn send_kickoff<H: RunHost>(
    host: &mut H,
    record: &KickoffRecord,
    dedupe_key: String,
    request_context: &serde_json::Value,
) -> Result<SignalAccepted, StartError> {
    host.clear_stop_request().await?;
    let signal = KickoffSignal {
        message: record.message.clone(),
        source_id: record.id.clone(),
        dedupe_key,
        request_context: request_context.clone(),
    };
    let sent = host.send_notification(&signal).await;
    classify_delivery(host, sent).await
}

/// `sendKickoff` + the redelivery loop, then `settle` and `close` (the `try`/`finally` of
/// dispatcher.js:2590-2656). Returns the run-start id.
pub async fn run_kickoff<H: RunHost>(
    host: &mut H,
    watch: &mut RunWatch,
    record: &KickoffRecord,
    request_context: &serde_json::Value,
) -> Result<String, StartError> {
    let result = match redeliver(host, watch, record, request_context).await {
        Ok(()) => run_watch::settle(host, watch, request_context).await,
        Err(error) => Err(error),
    };
    run_watch::close(host, watch);
    result.map(|()| kickoff_run_id(&record.kickoff_key, record.attempts))
}

/// The send-and-redeliver loop: while the agent accepts a `deliver`, wait for the run to end, stop
/// if a client asked to, re-arm, and resend under a retry key.
async fn redeliver<H: RunHost>(
    host: &mut H,
    watch: &mut RunWatch,
    record: &KickoffRecord,
    request_context: &serde_json::Value,
) -> Result<(), StartError> {
    let mut accepted = send_kickoff(
        host,
        record,
        initial_dedupe_key(&record.kickoff_key),
        request_context,
    )
    .await?;
    let mut generation = 0u32;
    while accepted.action == SignalAction::Deliver {
        if !run_watch::wait(host, watch).await? {
            return Err(StartError::unknown(
                "Factory kickoff is waiting on a run that has not ended.",
            ));
        }
        if host.stop_requested().await {
            return Err(StartError::Stopped);
        }
        watch.arm();
        generation += 1;
        let key = retry_dedupe_key(&record.kickoff_key, record.attempts, generation);
        accepted = send_kickoff(host, record, key, request_context).await?;
    }
    Ok(())
}
