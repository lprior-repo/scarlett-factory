use dioxus::prelude::*;
use serde_json::{Value, json};

use super::RunTarget;
use crate::api;

#[component]
pub(super) fn PauseRun(
    target: RunTarget,
    execution: i32,
    paused: bool,
    on_changed: EventHandler<()>,
) -> Element {
    let mut pending = use_signal(|| false);
    let mut error = use_signal(|| None::<&'static str>);
    let (action, label) = if paused {
        ("resume", "Resume workflow dispatch")
    } else {
        ("pause", "Pause workflow dispatch")
    };
    rsx! {
        button { id: "native-dispatch-control", r#type: "button", disabled: pending(),
            onclick: move |_| {
                if pending() { return; }
                pending.set(true);
                error.set(None);
                let path = format!("{}/{action}", target.path());
                let project = target.project.clone();
                spawn(async move {
                    match api::post_project::<Value>(&path, &project, &json!({"execution": execution})).await {
                        Ok(result) if result["paused"] == !paused => on_changed.call(()),
                        _ => error.set(Some("Could not confirm the dispatch change. Refresh the run before retrying.")),
                    }
                    pending.set(false);
                });
            }, "{label}"
        }
        if let Some(message) = error() {
            p { role: "alert", "{message}" }
        }
    }
}
