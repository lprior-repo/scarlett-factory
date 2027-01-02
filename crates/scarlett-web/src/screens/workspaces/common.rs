use dioxus::prelude::*;

pub fn empty_state(title: &str, description: &str) -> Element {
    rsx! {
        div { class: "rounded-md border border-line p-6 text-center",
            h2 { class: "font-medium", "{title}" }
            p { class: "mt-2 text-sm text-fg-3", "{description}" }
        }
    }
}

pub fn loading_state(label: &str) -> Element {
    rsx! { output { role: "status", class: "p-4 text-sm", "{label}" } }
}

pub fn error_state(
    title: &str,
    description: &str,
    onretry: Option<impl FnMut(Event<MouseData>) + 'static>,
) -> Element {
    rsx! {
        div { role: "alert", class: "rounded-md border border-coral p-6",
            h2 { class: "font-medium", "{title}" }
            p { class: "mt-2 text-sm", "{description}" }
            if let Some(onretry) = onretry {
                button { r#type: "button", class: "mt-3 rounded border px-3 py-1", onclick: onretry, "Try again" }
            }
        }
    }
}

pub fn status_pill(label: &str, detail: Option<&str>, tone: &str) -> Element {
    rsx! {
        output { aria_live: "polite", class: "inline-flex items-center gap-2 rounded-full bg-overlay px-3 py-1 text-xs",
            span { class: if tone == "error" { "size-2 rounded-full bg-coral" } else if tone == "connecting" { "size-2 animate-pulse rounded-full bg-amber" } else { "size-2 rounded-full bg-teal-500" } }
            span { "{label}" }
            if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
                span { class: "font-mono text-fg-3", "· {detail}" }
            }
        }
    }
}
