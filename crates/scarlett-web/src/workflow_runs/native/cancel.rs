use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::RunTarget;
use crate::api;

#[derive(Clone, Copy, PartialEq)]
enum Cancellation {
    Ready,
    Confirming,
    Sending,
    Queued,
    Rejected,
    Unknown,
}

#[derive(Deserialize)]
struct CancelResponse {
    queued: bool,
}

pub(super) fn cancellable_execution(report: &Value) -> Result<Option<i32>, &'static str> {
    let invalid = "Cancellation unavailable: the run report has invalid execution metadata.";
    let status = report
        .get("status")
        .and_then(Value::as_str)
        .ok_or(invalid)?;
    if !matches!(status, "running" | "waiting-budget") {
        return Ok(None);
    }
    let execution = report
        .get("execution")
        .and_then(Value::as_i64)
        .ok_or(invalid)?;
    let current = report
        .get("current_execution")
        .and_then(Value::as_i64)
        .ok_or(invalid)?;
    let execution = i32::try_from(execution).map_err(|_| invalid)?;
    let current = i32::try_from(current).map_err(|_| invalid)?;
    if execution < 0 || current < 0 {
        return Err(invalid);
    }
    Ok((execution == current).then_some(execution))
}

#[component]
pub(super) fn CancelRun(target: RunTarget, execution: i32) -> Element {
    let mut state = use_signal(|| Cancellation::Ready);
    rsx! {
        button { id: "native-cancel", r#type: "button", disabled: state() != Cancellation::Ready,
            onclick: move |_| state.set(Cancellation::Confirming), "Cancel root run" }
        if state() == Cancellation::Confirming {
            div { role: "group", aria_label: "Confirm root cancellation",
                p { "Request cancellation of this root run at execution {execution}? This is not complete until cancellation is committed." }
                button { id: "native-cancel-confirm", r#type: "button", onclick: move |_| {
                    if state() != Cancellation::Confirming { return; }
                    state.set(Cancellation::Sending);
                    let path = format!("{}/cancel", target.path());
                    let project = target.project.clone();
                    spawn(async move {
                        let result = api::post_project::<CancelResponse>(&path, &project, &serde_json::json!({"execution": execution})).await;
                        state.set(match result {
                            Ok(response) if response.queued => Cancellation::Queued,
                            Err(api::ApiError::Http { status: 409, .. }) => Cancellation::Rejected,
                            _ => Cancellation::Unknown,
                        });
                    });
                }, "Confirm cancellation" }
                button { id: "native-cancel-dismiss", r#type: "button",
                    onclick: move |_| state.set(Cancellation::Ready), "Keep running" }
            }
        }
        p { id: "native-cancel-status", role: "status",
            match state() {
                Cancellation::Ready | Cancellation::Confirming => "",
                Cancellation::Sending => "Submitting cancellation request…",
                Cancellation::Queued => "Cancellation queued, not yet committed. Refresh the run to check its status.",
                Cancellation::Rejected => "Cancellation was not queued: the execution is stale or cancellation was already requested. Refresh the run before trying again.",
                Cancellation::Unknown => "Could not confirm whether cancellation was queued. Refresh the run before trying again.",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_current_running_execution_can_be_cancelled() {
        let report =
            serde_json::json!({"status": "running", "execution": 2, "current_execution": 2});
        assert_eq!(cancellable_execution(&report), Ok(Some(2)));
        for report in [
            serde_json::json!({"status": "running", "execution": 1, "current_execution": 2}),
            serde_json::json!({"status": "success", "execution": 2, "current_execution": 2}),
            serde_json::json!({"status": "cancelled", "execution": 2, "current_execution": 2}),
        ] {
            assert_eq!(cancellable_execution(&report), Ok(None));
        }
        for report in [
            serde_json::json!({"status": "running", "execution": -1, "current_execution": -1}),
            serde_json::json!({"status": "running", "current_execution": 2}),
        ] {
            assert!(cancellable_execution(&report).is_err());
        }
    }
}
