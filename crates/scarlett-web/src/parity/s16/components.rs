use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AsyncState<T> {
    Loading,
    Ready(T),
    Failed(&'static str),
}

#[component]
pub fn LoadErrorView(message: String, retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "parity-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn EmptyState(message: String) -> Element {
    rsx! { p { class: "parity-empty", "{message}" } }
}

pub fn status_class(status: &str) -> &'static str {
    match status {
        "completed" | "reviewed" | "complete" => "parity-status-success",
        "failed" | "error" => "parity-status-error",
        "running" | "pending" | "needs-review" => "parity-status-pending",
        _ => "parity-status-neutral",
    }
}
