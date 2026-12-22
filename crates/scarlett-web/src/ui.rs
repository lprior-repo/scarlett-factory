use dioxus::prelude::*;

#[component]
pub(crate) fn EmptyState(
    title: String,
    description: Option<String>,
    child: Option<Element>,
) -> Element {
    rsx! {
        div { class: "empty-state", "data-testid": "empty-state",
            h1 { class: "empty-state-title", "{title}" }
            if let Some(description) = description {
                p { class: "empty-state-description muted", "{description}" }
            }
            if let Some(child) = child {
                {child}
            }
        }
    }
}

#[component]
pub(crate) fn ErrorPage(title: String, message: String, child: Option<Element>) -> Element {
    rsx! {
        main { class: "error-page", "data-testid": "error-page",
            h1 { "{title}" }
            p { class: "error", role: "alert", "{message}" }
            if let Some(child) = child {
                {child}
            }
        }
    }
}

#[component]
pub(crate) fn SessionSharingPopover(share_url: String) -> Element {
    let mut open = use_signal(|| false);
    let expanded = if open() { "true" } else { "false" };
    rsx! {
        div { class: "session-sharing", "data-testid": "session-sharing",
            button {
                r#type: "button",
                class: "session-sharing-toggle",
                "data-testid": "session-sharing-toggle",
                aria_expanded: expanded,
                aria_haspopup: "true",
                onclick: move |_| open.toggle(),
                "Share"
            }
            div { class: "session-sharing-panel", "data-testid": "session-sharing-panel", hidden: !open(),
                if open() {
                    p { "Share this session" }
                    input {
                        r#type: "text",
                        class: "session-sharing-url",
                        "data-testid": "session-sharing-url",
                        readonly: true,
                        value: "{share_url}"
                    }
                }
            }
        }
    }
}
