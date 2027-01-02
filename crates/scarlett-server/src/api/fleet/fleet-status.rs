use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::{ProjectReads, request_auth::resolve_request_auth, native_json};

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let _auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
    };
    if storage.fleet_config.is_none() {
        return native_json(
            StatusCode::OK,
            json!({"configured": false}),
            request.headers(),
        );
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    match scarlett_runtime::pg::fleet::summary(&storage.pool, "public", now_ms, 60_000).await {
        Ok(snapshot) => {
            let verified_shipments =
                scarlett_runtime::fleet_metrics::shipments::verified_shipments_in_window(
                    storage.fleet_config.as_deref(),
                    now_ms,
                    60_000,
                );
            let hourly_integrations =
                scarlett_runtime::fleet_metrics::shipments::verified_shipments_in_window(
                    storage.fleet_config.as_deref(),
                    now_ms,
                    3_600_000,
                );
            native_json(
                StatusCode::OK,
                json!({
                    "configured": true,
                    "scope": "global",
                    "observationComplete": snapshot.observation_complete,
                    "actualRunning": if snapshot.observation_complete { Some(snapshot.actual_running) } else { None },
                    "ledgerRunning": snapshot.ledger_running,
                    "reservedSlots": snapshot.reserved_slots,
                    "parked": snapshot.parked,
                    "drift": if snapshot.observation_complete { Some(snapshot.drift) } else { None },
                    "oldestQueueAgeMs": snapshot.oldest_queue_age_ms,
                    "capacity": snapshot.capacity,
                    "availableSlots": snapshot.available_slots,
                    "blockers": snapshot.blockers.iter().map(|blocker| {
                        json!({"reason":blocker_name(&blocker.reason),"count":blocker.count})
                    }).collect::<Vec<_>>(),
                    "throughputPerMinute": snapshot.throughput.admissions_per_minute,
                    "throughput": {
                        "windowMs": snapshot.throughput.window_ms,
                        "windowComplete": snapshot.throughput.window_complete,
                        "admissionsStarted": snapshot.throughput.admissions_started,
                        "admissionsPerMinute": snapshot.throughput.admissions_per_minute,
                        "workerStarts": snapshot.throughput.worker_starts,
                        "completions": snapshot.throughput.completions,
                        "completionsPerMinute": snapshot.throughput.completions_per_minute,
                        "completionSuccesses": snapshot.throughput.completion_successes,
                        "failures": snapshot.throughput.failures,
                        "failuresPerMinute": snapshot.throughput.failures_per_minute,
                        "cancellations": snapshot.throughput.cancellations,
                        "leaseExpirations": snapshot.throughput.lease_expirations,
                        "verifiedShipments": verified_shipments.as_ref().map(|metrics| metrics.verified_shipments),
                        "verifiedShipmentsPerMinute": verified_shipments.as_ref().map(|metrics| metrics.verified_shipments_per_minute),
                        "verifiedIntegrationsPerHour": hourly_integrations.as_ref().map(|metrics| metrics.verified_shipments),
                        "replenishments": snapshot.throughput.replenishments,
                        "replenishmentsPerMinute": snapshot.throughput.replenishments_per_minute,
                        "replenishmentDelaySamples": snapshot.throughput.replenishment_delay_samples,
                        "replenishmentDelayComplete": snapshot.throughput.replenishment_delay_complete,
                        "replenishmentDelayP50Ms": snapshot.throughput.replenishment_delay_p50_ms,
                        "replenishmentDelayAvgMs": snapshot.throughput.replenishment_delay_avg_ms
                    },
                    "runningAuto": snapshot.running_auto,
                    "runningSolLow": snapshot.running_sol_low,
                    "reservedAuto": snapshot.reserved_auto,
                    "reservedSolLow": snapshot.reserved_sol_low,
                    "solLowTargetMax": snapshot.sol_low_target_max,
                    "solLowRatioDrift": snapshot.sol_low_ratio_drift,
                    "solLowAutoRatio": snapshot.sol_low_auto_ratio,
                    "policy": {"globalCap":snapshot.capacity,"solLowAutoRatio":snapshot.sol_low_auto_ratio,"generation":snapshot.policy_generation},
                    "intake": {
                        "paused": snapshot.intake.paused,
                        "actor": snapshot.intake.actor,
                        "reason": snapshot.intake.reason,
                        "updatedAtMs": snapshot.intake.updated_at_ms
                    },
                }),
                request.headers(),
            )
        }
        Err(_) => internal_error(request.headers()),
    }
}

fn blocker_name(reason: &scarlett_core::fleet::BlockReason) -> &'static str {
    match reason {
        scarlett_core::fleet::BlockReason::IntakeFrozen => "intakeFrozen",
        scarlett_core::fleet::BlockReason::NotReady => "notReady",
        scarlett_core::fleet::BlockReason::DuplicateOwner => "duplicateOwner",
        scarlett_core::fleet::BlockReason::DuplicateWork => "duplicateWork",
        scarlett_core::fleet::BlockReason::Capacity => "capacity",
        scarlett_core::fleet::BlockReason::ResourceBudget => "resourceBudget",
        scarlett_core::fleet::BlockReason::SolLowRatio => "solLowRatio",
        scarlett_core::fleet::BlockReason::UnsupportedModel => "unsupportedModel",
    }
}

fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"fleet_status_unavailable"}),
        headers,
    )
}
