use dioxus::prelude::*;

#[component]
pub(crate) fn Skeleton(label: String, #[props(default = 3)] lines: u8) -> Element {
    rsx! {
        div { class: "skeleton", role: "status", aria_busy: "true",
            p { class: "skeleton-label", "{label}" }
            for line in 0..lines {
                span { key: "{line}", class: "skeleton-line", aria_hidden: "true" }
            }
        }
    }
}
