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
        div { class: "screen-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn EmptyState(message: String) -> Element {
    rsx! { p { class: "screen-empty", "{message}" } }
}

pub fn status_class(status: &str) -> &'static str {
    match status {
        "completed" | "reviewed" | "complete" => "screen-status-success",
        "failed" | "error" => "screen-status-error",
        "running" | "pending" | "needs-review" => "screen-status-pending",
        _ => "screen-status-neutral",
    }
}
