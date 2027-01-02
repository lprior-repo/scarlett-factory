use dioxus::prelude::*;
use serde::Deserialize;

use crate::{
    api,
    shell::ErrorNotice,
    ui::{StatusBadge, Tone},
};

mod placements;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
enum FleetResponse {
    On(FleetStatus),
    Off(FleetOff),
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct FleetOff {
    #[serde(deserialize_with = "require_false")]
    configured: bool,
}

fn require_false<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let configured = bool::deserialize(deserializer)?;
    if configured {
        return Err(serde::de::Error::custom("Fleet is configured"));
    }
    Ok(configured)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct FleetStatus {
    #[serde(rename = "configured", deserialize_with = "require_true")]
    _configured: bool,
    scope: String,
    observation_complete: bool,
    actual_running: Option<u16>,
    ledger_running: u16,
    reserved_slots: u16,
    parked: u64,
    drift: Option<i64>,
    oldest_queue_age_ms: Option<i64>,
    capacity: u16,
    available_slots: u16,
    blockers: Vec<FleetBlocker>,
    throughput_per_minute: f64,
    throughput: FleetThroughput,
    running_auto: u16,
    running_sol_low: u16,
    reserved_auto: u16,
    reserved_sol_low: u16,
    sol_low_target_max: u16,
    sol_low_ratio_drift: i32,
    sol_low_auto_ratio: u16,
    policy: FleetPolicy,
    intake: FleetIntake,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct FleetPolicy {
    global_cap: u16,
    sol_low_auto_ratio: u16,
    generation: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct FleetBlocker {
    reason: String,
    count: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct FleetThroughput {
    window_ms: u64,
    window_complete: bool,
    admissions_started: u64,
    admissions_per_minute: f64,
    worker_starts: u64,
    completions: u64,
    completions_per_minute: f64,
    completion_successes: u64,
    failures: u64,
    failures_per_minute: f64,
    cancellations: u64,
    lease_expirations: u64,
    verified_shipments: Option<u64>,
    verified_shipments_per_minute: Option<f64>,
    replenishments: u64,
    replenishments_per_minute: f64,
    replenishment_delay_samples: u64,
    replenishment_delay_complete: bool,
    replenishment_delay_p50_ms: Option<f64>,
    replenishment_delay_avg_ms: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct FleetIntake {
    paused: bool,
    actor: Option<String>,
    reason: Option<String>,
    updated_at_ms: i64,
}

async fn load_status(project: &str) -> Result<FleetResponse, api::ApiError> {
    api::get_project("/api/factory/fleet/status", project).await
}

fn require_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let configured = bool::deserialize(deserializer)?;
    if !configured {
        return Err(serde::de::Error::custom("Fleet is not configured"));
    }
    Ok(configured)
}

fn drift_label(drift: i64) -> &'static str {
    if drift == 0 {
        "Reconciled"
    } else if drift > 0 {
        "Observed workers exceed ledger"
    } else {
        "Ledger workers missing from observation"
    }
}

fn ratio_label(drift: i32) -> &'static str {
    if drift == 0 {
        "At target"
    } else if drift > 0 {
        "Over target"
    } else {
        "Below target"
    }
}

fn queue_age(age_ms: i64) -> String {
    let Ok(total_ms) = u64::try_from(age_ms) else {
        return "Unavailable".into();
    };
    let total_seconds = total_ms / 1000;
    let days = total_seconds / 86_400;
    let hours = (total_seconds % 86_400) / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

fn metric(value: Option<f64>) -> String {
    value
        .filter(|value| value.is_finite())
        .map(|value| format!("{value:.1}"))
        .unwrap_or_else(|| "Unavailable".into())
}

fn metric_ms(value: Option<f64>) -> String {
    value
        .filter(|value| value.is_finite())
        .map(|value| format!("{value:.0} ms"))
        .unwrap_or_else(|| "Unavailable".into())
}

#[component]
pub(crate) fn FleetPage(project_id: String) -> Element {
    let mut refresh = use_signal(|| 0_u64);
    let placement_project = project_id.clone();
    let status = use_resource({
        let project_id = project_id.clone();
        move || {
            let _refresh = refresh();
            let project_id = project_id.clone();
            async move { load_status(&project_id).await }
        }
    });
    rsx! {
        main { class: "fleet-page", "data-testid": "fleet-page",
            header { class: "fleet-page-header",
                div {
                    p { class: "fleet-kicker", "Factory operations" }
                    h1 { "Fleet" }
                    p { class: "muted", "Read-only view of globally observed workers, reservations, queue health, and policy." }
                }
                button { r#type: "button", onclick: move |_| refresh.with_mut(|value| *value = value.saturating_add(1)), "Refresh fleet" }
                if status.pending() && status.read().is_some() {
                    p { role: "status", class: "muted", "Refreshing; the displayed fleet snapshot may be stale." }
                }
            }
            placements::Placements { project_id: placement_project, refresh: refresh() }
            match &*status.read() {
                None => rsx! { p { role: "status", "Loading fleet status…" } },
                Some(Err(error)) => rsx! {
                    section { class: "fleet-unavailable", "data-testid": "fleet-unavailable", aria_labelledby: "fleet-unavailable-heading",
                        h2 { id: "fleet-unavailable-heading", "Fleet status unavailable" }
                        ErrorNotice { message: error.to_string() }
                        p { class: "muted", "No live fleet values are shown while the authenticated status endpoint is unavailable." }
                    }
                },
                Some(Ok(FleetResponse::Off(_))) => rsx! {
                    section { class: "fleet-unavailable", "data-testid": "fleet-off", aria_labelledby: "fleet-off-heading",
                        h2 { id: "fleet-off-heading", "Fleet is off" }
                        p { class: "muted", "Configure and enable the fleet with SCARLETT_FLEET_CONFIG to view fleet status." }
                    }
                },
                Some(Ok(FleetResponse::On(snapshot))) => {
                    let observation_complete = snapshot.observation_complete && snapshot.actual_running.is_some() && snapshot.drift.is_some();
                    let occupied = if observation_complete {
                        snapshot.actual_running.map(|running| u64::from(running) + u64::from(snapshot.reserved_slots))
                    } else {
                        None
                    };
                    let utilization = occupied.and_then(|occupied| {
                        (snapshot.capacity != 0)
                            .then(|| occupied.saturating_mul(100) / u64::from(snapshot.capacity))
                    });
                    let capacity_display = occupied.map_or_else(
                        || format!("Unavailable + {} reserved / {}", snapshot.reserved_slots, snapshot.capacity),
                        |occupied| format!("{occupied} / {}", snapshot.capacity),
                    );
                    let actual_running_display = if observation_complete {
                        snapshot.actual_running.map_or_else(|| "Unavailable".to_owned(), |count| count.to_string())
                    } else {
                        "Unavailable".to_owned()
                    };
                    let reconciliation_display = if observation_complete {
                        snapshot.drift.map(drift_label).unwrap_or("Observation unavailable")
                    } else {
                        "Observation incomplete"
                    };
                    let queue_age = snapshot
                        .oldest_queue_age_ms
                        .map(queue_age)
                        .unwrap_or_else(|| "No queue age reported".into());
                    let paused_label = if snapshot.intake.paused {
                        "Paused"
                    } else {
                        "Accepting intake"
                    };
                    let blocker_count = snapshot
                        .blockers
                        .iter()
                        .fold(0_u64, |total, blocker| total.saturating_add(blocker.count));
                    let verified_shipments = snapshot
                        .throughput
                        .verified_shipments
                        .map(|count| count.to_string())
                        .unwrap_or_else(|| "Unavailable".into());
                    let verified_rate = metric(snapshot.throughput.verified_shipments_per_minute);
                    rsx! {
                        section { class: "fleet-scope", "data-testid": "fleet-scope",
                            span { class: "fleet-scope-label", "Scope" }
                            strong { "{snapshot.scope}" }
                            span { class: "muted", "Policy generation {snapshot.policy.generation}" }
                            if snapshot.intake.paused {
                                StatusBadge { tone: Tone::Warning, label: "Intake paused" }
                            } else {
                                StatusBadge { tone: Tone::Good, label: "Intake active" }
                            }
                        }
                        div { class: "fleet-grid",
                            crate::ui::Panel { class: "fleet-card", heading: "fleet-capacity-heading",
                                h2 { id: "fleet-capacity-heading", "Capacity" }
                                p { class: "fleet-primary-stat", "{capacity_display}" }
                                p { class: "muted", "Observed running workers plus durable reservations" }
                                p { class: "muted", "Ledger running excludes workers not yet promoted." }
                                if let Some(percent) = utilization {
                                    div { class: "fleet-meter",
                                        progress { max: "100", value: "{percent}", aria_label: "Fleet utilization" }
                                        span { "{percent}% utilized" }
                                    }
                                    if percent > 100 {
                                        p { class: "warning", "Observed occupancy exceeds configured capacity." }
                                    }
                                } else {
                                    p { class: "muted", "Utilization unavailable: observation is incomplete or capacity is zero." }
                                }
                                dl { class: "fleet-stats",
                                    div { dt { "Actual running" } dd { "{actual_running_display}" } }
                                    div { dt { "Ledger running" } dd { "{snapshot.ledger_running}" } }
                                    div { dt { "Reserved slots" } dd { "{snapshot.reserved_slots}" } }
                                    div { dt { "Available slots" } dd { "{snapshot.available_slots}" } }
                                    div { dt { "Parked" } dd { "{snapshot.parked}" } }
                                }
                            }
                            crate::ui::Panel { class: "fleet-card", heading: "fleet-queue-heading",
                                h2 { id: "fleet-queue-heading", "Queue & blockers" }
                                p { class: "fleet-primary-stat", "{queue_age}" }
                                p { class: "muted", "Oldest queued work age" }
                                dl { class: "fleet-stats",
                                    div { dt { "Ledger admissions per minute" } dd { "{metric(Some(snapshot.throughput_per_minute))}" } }
                                    div { dt { "Blocking conditions" } dd { "{blocker_count}" } }
                                }
                                if !snapshot.blockers.is_empty() {
                                    h3 { "Blockers" }
                                    ul { class: "fleet-blockers",
                                        for blocker in snapshot.blockers.iter() {
                                            li { key: "{blocker.reason}", span { "{blocker.reason}" } strong { "{blocker.count}" } }
                                        }
                                    }
                                }
                            }
                            crate::ui::Panel { class: "fleet-card", heading: "fleet-ratio-heading",
                                h2 { id: "fleet-ratio-heading", "Model tier policy" }
                                p { class: "fleet-primary-stat", "{snapshot.sol_low_auto_ratio}:1" }
                                p { class: "muted", "Configured policy {snapshot.policy.sol_low_auto_ratio}:1; maximum SolLow ratio to ledger running Auto" }
                                if !observation_complete {
                                    p { class: "warning", "Worker observation is incomplete; aggregate running count and reconciliation are unavailable." }
                                }
                                dl { class: "fleet-stats",
                                    div { dt { "Global capacity limit" } dd { "{snapshot.policy.global_cap}" } }
                                    div { dt { "Running Auto" } dd { "{snapshot.running_auto}" } }
                                    div { dt { "Reserved Auto" } dd { "{snapshot.reserved_auto}" } }
                                    div { dt { "Running SolLow" } dd { "{snapshot.running_sol_low}" } }
                                    div { dt { "Reserved SolLow" } dd { "{snapshot.reserved_sol_low}" } }
                                    div { dt { "SolLow target maximum" } dd { "{snapshot.sol_low_target_max}" } }
                                    div { dt { "SolLow ratio drift" } dd { class: if snapshot.sol_low_ratio_drift == 0 { "fleet-drift-good" } else { "fleet-drift-warning" }, "{snapshot.sol_low_ratio_drift:+}" } }
                                }
                                p { class: "muted", "{ratio_label(snapshot.sol_low_ratio_drift)}; ledger running + reserved SolLow minus target maximum." }
                            }
                            crate::ui::Panel { class: "fleet-card", heading: "fleet-reconciliation-heading",
                                h2 { id: "fleet-reconciliation-heading", "Observation reconciliation" }
                                if observation_complete {
                                    if let Some(drift) = snapshot.drift {
                                        p { class: if drift == 0 { "fleet-primary-stat fleet-drift-good" } else { "fleet-primary-stat fleet-drift-warning" }, "{drift:+}" }
                                    } else {
                                        p { class: "fleet-primary-stat muted", "Unavailable" }
                                    }
                                } else {
                                    p { class: "fleet-primary-stat muted", "Unavailable" }
                                }
                                if observation_complete && snapshot.drift.is_some_and(|drift| drift > 0) {
                                    p { class: "warning", "Observed running workers exceed ledger-promoted workers." }
                                } else if observation_complete && snapshot.drift.is_some_and(|drift| drift < 0) {
                                    p { class: "warning", "Ledger-promoted workers are missing from the current observation." }
                                }
                                p { class: "muted", "Observed running workers minus ledger-promoted workers" }
                                p { class: "fleet-status-line", "{reconciliation_display}" }
                                p { class: "muted", "Per-role drift is not reported by this endpoint." }
                            }
                            crate::ui::Panel { class: "fleet-card", heading: "fleet-throughput-heading",
                                h2 { id: "fleet-throughput-heading", "Measured throughput" }
                                p { class: "muted", "Event-ledger window: {snapshot.throughput.window_ms} ms" }
                                if !snapshot.throughput.window_complete {
                                    p { class: "warning", "Metrics window is incomplete; figures may be partial." }
                                }
                                dl { class: "fleet-stats",
                                    div { dt { "Admissions started" } dd { "{snapshot.throughput.admissions_started}" } }
                                    div { dt { "Admissions per minute" } dd { "{metric(Some(snapshot.throughput.admissions_per_minute))}" } }
                                    div { dt { "Worker starts" } dd { "{snapshot.throughput.worker_starts}" } }
                                    div { dt { "Completions" } dd { "{snapshot.throughput.completions}" } }
                                    div { dt { "Successful completions" } dd { "{snapshot.throughput.completion_successes}" } }
                                    div { dt { "Completions per minute" } dd { "{metric(Some(snapshot.throughput.completions_per_minute))}" } }
                                    div { dt { "Failures" } dd { "{snapshot.throughput.failures}" } }
                                    div { dt { "Failures per minute" } dd { "{metric(Some(snapshot.throughput.failures_per_minute))}" } }
                                    div { dt { "Cancellations" } dd { "{snapshot.throughput.cancellations}" } }
                                    div { dt { "Lease expirations" } dd { "{snapshot.throughput.lease_expirations}" } }
                                    div { dt { "Verified shipments" } dd { "{verified_shipments}" } }
                                    div { dt { "Verified shipments per minute" } dd { "{verified_rate}" } }
                                    div { dt { "Replenishments" } dd { "{snapshot.throughput.replenishments}" } }
                                    div { dt { "Replenishments per minute" } dd { "{metric(Some(snapshot.throughput.replenishments_per_minute))}" } }
                                    div { dt { "Replenishment delay samples" } dd { "{snapshot.throughput.replenishment_delay_samples}" } }
                                    div { dt { "Replenishment delays complete" } dd { if snapshot.throughput.replenishment_delay_complete { "Yes" } else { "No" } } }
                                    div { dt { "Replenishment delay (p50)" } dd { "{metric_ms(snapshot.throughput.replenishment_delay_p50_ms)}" } }
                                    div { dt { "Replenishment delay (average)" } dd { "{metric_ms(snapshot.throughput.replenishment_delay_avg_ms)}" } }
                                }
                            }
                            crate::ui::Panel { class: "fleet-card", heading: "fleet-intake-heading",
                                h2 { id: "fleet-intake-heading", "Intake" }
                                p { class: if snapshot.intake.paused { "fleet-status-line fleet-drift-warning" } else { "fleet-status-line fleet-drift-good" }, "{paused_label}" }
                                if let Some(actor) = snapshot.intake.actor.as_deref() {
                                    p { "Updated by {actor}" }
                                }
                                if let Some(reason) = snapshot.intake.reason.as_deref() {
                                    p { class: "muted", "{reason}" }
                                }
                                p { class: "muted", "Intake status updated at Unix time {snapshot.intake.updated_at_ms} ms." }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FleetOff, FleetResponse, FleetStatus, drift_label, queue_age, ratio_label};

    #[test]
    fn status_decodes_the_live_wire_contract_without_inventing_optional_values() {
        let parsed = serde_json::from_str::<FleetStatus>(
            r#"{
                "configured":true,
                "scope":"global",
                "observationComplete":true,
                "actualRunning":12,
                "ledgerRunning":11,
                "reservedSlots":3,
                "parked":2,
                "drift":-1,
                "oldestQueueAgeMs":-5,
                "capacity":20,
                "availableSlots":5,
                "blockers":[{"reason":"resourceBudget","count":2}],
                "throughputPerMinute":4.5,
                "throughput":{
                    "windowMs":60000,
                    "windowComplete":false,
                    "admissionsStarted":5,
                    "admissionsPerMinute":5.0,
                    "workerStarts":4,
                    "completions":3,
                    "completionsPerMinute":3.0,
                    "completionSuccesses":2,
                    "failures":1,
                    "failuresPerMinute":1.0,
                    "cancellations":0,
                    "leaseExpirations":0,
                    "verifiedShipments":null,
                    "verifiedShipmentsPerMinute":null,
                    "replenishments":2,
                    "replenishmentsPerMinute":2.0,
                    "replenishmentDelaySamples":0,
                    "replenishmentDelayComplete":false,
                    "replenishmentDelayP50Ms":null,
                    "replenishmentDelayAvgMs":null
                },
                "runningAuto":10,
                "runningSolLow":2,
                "reservedAuto":2,
                "reservedSolLow":1,
                "solLowTargetMax":5,
                "solLowRatioDrift":-2,
                "solLowAutoRatio":2,
                "policy":{"globalCap":20,"solLowAutoRatio":2,"generation":7},
                "intake":{"paused":true,"actor":null,"reason":"operator hold","updatedAtMs":42}
            }"#,
        );
        assert!(
            parsed.is_ok(),
            "status should match the observer endpoint contract: {parsed:?}"
        );
        let Ok(status) = parsed else {
            return;
        };

        assert_eq!(status.scope, "global");
        assert!(matches!(
            serde_json::from_str::<FleetResponse>(r#"{"configured":true,"scope":"global"}"#),
            Err(_)
        ));
        assert_eq!(status.policy.global_cap, 20);
        assert_eq!(status.policy.sol_low_auto_ratio, 2);
        assert!(status.observation_complete);
        assert_eq!(status.actual_running, Some(12));
        assert_eq!(status.ledger_running, 11);
        assert_eq!(status.parked, 2);
        assert_eq!(status.capacity, 20);
        assert_eq!(status.available_slots, 5);
        let Some(blocker) = status.blockers.first() else {
            panic!("fixture contains one blocker");
        };
        assert_eq!(blocker.reason, "resourceBudget");
        assert_eq!(blocker.count, 2);
        assert_eq!(status.reserved_slots, 3);
        assert_eq!(status.oldest_queue_age_ms, Some(-5));
        assert_eq!(queue_age(-5), "Unavailable");
        assert_eq!(status.drift, Some(-1));
        assert_eq!(status.throughput.completion_successes, 2);
        assert_eq!(status.throughput_per_minute, 4.5);
        assert_eq!(status.throughput.verified_shipments, None);
        assert_eq!(status.throughput.verified_shipments_per_minute, None);
        assert!(!status.throughput.window_complete);
        assert_eq!(status.throughput.replenishment_delay_samples, 0);
        assert!(!status.throughput.replenishment_delay_complete);
        assert_eq!(status.throughput.replenishment_delay_p50_ms, None);
        assert_eq!(status.sol_low_target_max, 5);
        assert_eq!(status.running_auto, 10);
        assert_eq!(status.running_sol_low, 2);
        assert_eq!(status.reserved_auto, 2);
        assert_eq!(status.reserved_sol_low, 1);
        assert_eq!(status.sol_low_ratio_drift, -2);
        assert!(status.intake.paused);
    }

    #[test]
    fn fleet_off_response_decodes_without_fabricating_status_values() {
        assert!(matches!(
            serde_json::from_str::<FleetResponse>(r#"{"configured":false}"#),
            Ok(FleetResponse::Off(FleetOff { configured: false }))
        ));
        assert!(serde_json::from_str::<FleetResponse>(r#"{"configured":true}"#).is_err());
    }

    #[test]
    fn missing_live_fields_fail_closed_instead_of_defaulting_to_zero() {
        assert!(serde_json::from_str::<FleetStatus>(r#"{"scope":"global"}"#).is_err());
        let incomplete = r#"{"configured":true,"scope":"global","observationComplete":false,"actualRunning":null,"ledgerRunning":4,"reservedSlots":1,"parked":0,"drift":null,"oldestQueueAgeMs":null,"capacity":20,"availableSlots":19,"blockers":[],"throughputPerMinute":0.0,"throughput":{"windowMs":1,"windowComplete":false,"admissionsStarted":0,"admissionsPerMinute":0.0,"workerStarts":0,"completions":0,"completionsPerMinute":0.0,"completionSuccesses":0,"failures":0,"failuresPerMinute":0.0,"cancellations":0,"leaseExpirations":0,"verifiedShipments":null,"verifiedShipmentsPerMinute":null,"replenishments":0,"replenishmentsPerMinute":0.0,"replenishmentDelaySamples":0,"replenishmentDelayComplete":false,"replenishmentDelayP50Ms":null,"replenishmentDelayAvgMs":null},"runningAuto":10,"runningSolLow":2,"reservedAuto":3,"reservedSolLow":1,"solLowTargetMax":5,"solLowRatioDrift":-2,"solLowAutoRatio":99,"policy":{"globalCap":20,"solLowAutoRatio":99,"generation":1},"intake":{"paused":false,"actor":null,"reason":null,"updatedAtMs":0}}"#;
        let parsed = serde_json::from_str::<FleetStatus>(incomplete);
        assert!(
            parsed.is_ok(),
            "incomplete observation should remain a valid wire response"
        );
        if let Ok(status) = parsed {
            assert!(!status.observation_complete);
            assert_eq!(status.actual_running, None);
            assert_eq!(status.drift, None);
            assert_eq!(status.ledger_running, 4);
            assert_eq!(status.reserved_slots, 1);
            assert_eq!(status.running_auto, 10);
            assert_eq!(status.running_sol_low, 2);
            assert_eq!(status.sol_low_target_max, 5);
            assert_eq!(status.sol_low_ratio_drift, -2);
        }
    }

    #[test]
    fn status_labels_distinguish_reconciliation_and_ratio_drift() {
        assert_eq!(drift_label(0), "Reconciled");
        assert_eq!(drift_label(1), "Observed workers exceed ledger");
        assert_eq!(drift_label(-1), "Ledger workers missing from observation");
        assert_eq!(ratio_label(0), "At target");
        assert_eq!(ratio_label(1), "Over target");
        assert_eq!(ratio_label(-1), "Below target");
    }

    #[test]
    fn queue_age_is_human_readable_and_rejects_invalid_values() {
        assert_eq!(queue_age(0), "0s");
        assert_eq!(queue_age(65_000), "1m 5s");
        assert_eq!(queue_age(3_661_000), "1h 1m");
        assert_eq!(queue_age(-1), "Unavailable");
        assert_eq!(queue_age(i64::MIN), "Unavailable");
    }
}
